//! `NativeOverlayShell` — the imperative overlay API the runtime uses.
//!
//! Internally the shim owns an `Arc<SharedState>` (the shared,
//! framework-agnostic snapshot of the overlay), an `Arc<IconCache>`,
//! and a slot holding the WebView host's `EventLoopProxy<UiCommand>`.
//! Every public setter mutates the shared state and, when the change
//! is user-visible, posts a [`UiCommand`] to the host so the WebView
//! re-renders. The host event loop runs on the **main thread** (via
//! [`crate::overlay::host::run`]); the runtime's message pump runs on a
//! **worker thread** and drains a `crossbeam_channel` that the WebView
//! IPC handler, the hotkey listener, and the tray all write to.
//!
//! This is the *only* public surface of the new `overlay` module.

#![cfg(target_os = "windows")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use tao::event_loop::EventLoopProxy;

use crate::overlay::host::{HideAck, UiCommand};
use crate::overlay::icons::IconCache;
use crate::overlay::model::{AppPage, GpuiRowTarget, OverlayEvent, OverlayRow, QueryRevision, QuickLaunchItem, SharedState, ShimState};

/// A safe-to-clone handle to the WebView overlay. Cheap to clone
/// (`Arc` inside) so callers like `runtime_loop.rs` can hold one
/// across the lifetime of the runtime.
#[derive(Clone)]
pub struct NativeOverlayShell {
    inner: Arc<Inner>,
}

/// One step of the icon-prefetch thread.
enum PrefetchStep {
    /// A batch of paths to decode.
    Batch(Vec<String>),
    /// Woken with nothing queued: a token that outlived the work it announced.
    Idle,
    /// Every sender is gone, so nothing will ever arrive again.
    Stop,
}

/// Wait for the next icon batch, blocking until there is one.
///
/// The producer stores the work slot *before* it sends its token, so a wake-up
/// can never arrive ahead of the work it announces. That is what the previous
/// `recv_timeout(50ms)` claimed to guard against, at the cost of twenty wake-ups
/// a second for the entire life of the process — a timer that fired whether or
/// not anyone was typing, and that also kept the thread alive after the shell
/// was gone.
fn next_prefetch_step(notify: &Receiver<()>, work: &Mutex<Option<Vec<String>>>) -> PrefetchStep {
    if notify.recv().is_err() {
        return PrefetchStep::Stop;
    }
    let mut slot = match work.lock() {
        Ok(slot) => slot,
        // Poisoned: the previous holder panicked. Stop rather than decode with
        // a half-updated cache, matching what the old loop did on a bad lock.
        Err(_) => return PrefetchStep::Stop,
    };
    match slot.take() {
        Some(paths) if !paths.is_empty() => PrefetchStep::Batch(paths),
        _ => PrefetchStep::Idle,
    }
}

struct Inner {
    state: Arc<SharedState>,
    icon_cache: Arc<IconCache>,
    is_running: Arc<AtomicBool>,
    /// Filled in by [`crate::overlay::host::run`] once the event loop
    /// is built. `None` until then — setters degrade to state-only
    /// updates (the host pushes the full snapshot on `WebviewReady`).
    proxy: Arc<Mutex<Option<EventLoopProxy<UiCommand>>>>,
    /// Send a stop signal to the message pump. When the host event loop
    /// exits, the runtime calls `stop()` so the worker thread unblocks
    /// immediately instead of waiting for the next recv_timeout tick.
    stop_tx: Sender<()>,
    stop_rx: Receiver<()>,
    /// Shared work slot for the single persistent icon-prefetch thread.
    /// `set_results()` and `set_quick_launch_items()` replace the contents;
    /// the worker always processes the latest batch — old work is discarded.
    /// `prefetch_notify_tx` wakes the thread; it blocks on the channel
    /// rather than polling. Only the worker thread holds the `Receiver` —
    /// a second stored receiver would steal wake tokens (MPMC fan-out)
    /// and reintroduce the delay.
    prefetch_work: Arc<Mutex<Option<Vec<String>>>>,
    prefetch_notify_tx: Sender<()>,
    /// Wake-up for the single persistent media-refresh thread. Refresh
    /// requests only set this flag — the worker always snapshots the
    /// *current* session, so coalesced ticks never pile up work.
    /// Media snapshot does blocking WinRT calls and must never run on
    /// the host event-loop thread (a slow session wedges the overlay).
    media_dirty: Arc<AtomicBool>,
    media_notify_tx: Sender<()>,
    #[cfg(feature = "gpui-panel")]
    media_controls: Option<Sender<(String, crate::media::Transport)>>,

}

impl NativeOverlayShell {
    /// Construct the shell. Does not create the window or WebView; the
    /// runtime calls [`crate::overlay::host::run`] on the main thread
    /// for that, and [`run_message_pump`] on a worker thread to drive
    /// the runtime callback.
    pub fn create() -> Result<Self, String> {
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(1);
        let prefetch_work: Arc<Mutex<Option<Vec<String>>>> = Arc::new(Mutex::new(None));
        // Rendezvous wake-up: `set_results` offers a token. The producer
        // stores the work slot before it sends, so the consumer can block on
        // the channel with no timeout and still never miss a batch.
        let (prefetch_notify_tx, prefetch_notify_for_thread) =
            crossbeam_channel::bounded::<()>(1);
        let icon_cache = Arc::new(IconCache::default().with_default_disk_cache());
        let icon_cache_for_thread = icon_cache.clone();
        let prefetch_work_for_thread = prefetch_work.clone();
        // Hoisted above the prefetch thread spawn so the thread can
        // notify the host once icons are decoded (progressive render).
        // The host fills this slot with its EventLoopProxy in `run`;
        // proxy_slot() returns the same Arc the thread holds.
        let proxy: Arc<Mutex<Option<EventLoopProxy<UiCommand>>>> = Arc::new(Mutex::new(None));
        let proxy_for_thread = proxy.clone();
        let proxy_for_media = proxy.clone();
        #[cfg(feature = "gpui-panel")]
        let publish_native_media = super::gpui_host::enabled();
        let (media_notify_tx, media_notify_for_thread) =
            crossbeam_channel::bounded::<()>(1);
        let media_dirty: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
        // One bounded FIFO only for the opted-in renderer. A hung SMTC
        // source cannot accumulate commands or spawn an unbounded thread pool.
        #[cfg(feature = "gpui-panel")]
        let media_controls = if publish_native_media {
            let (tx, rx) = crossbeam_channel::bounded::<(String, crate::media::Transport)>(8);
            let dirty = media_dirty.clone();
            let refresh = media_notify_tx.clone();
            std::thread::Builder::new().name("nex-media-controls".into()).spawn(move || {
                for (key, intent) in rx {
                    if let Err(error) = intent.run(&key) {
                        crate::logging::warn(&format!("[nex] media control failed: {error}"));
                    }
                    dirty.store(true, Ordering::SeqCst);
                    let _ = refresh.try_send(());
                }
            }).map_err(|e| format!("native media worker: {e}"))?;
            Some(tx)
        } else { None };
        let media_dirty_for_thread = media_dirty.clone();
        // A hung WinRT call abandons its snapshot thread (see the 3s timeout
        // below). Without this flag every 500ms tick would spawn another
        // thread into the same hung session — unbounded pile-up until the
        // process keels over. While one snapshot is in flight, ticks just
        // coalesce into it.
        let media_inflight: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
        let media_inflight_for_thread = media_inflight.clone();

        // Spawn a single persistent media-refresh thread. WinRT session
        // calls can block (slow thumbnails, busy sessions) — they run
        // here, never on the host event-loop thread. Only ready JSON is
        // posted back via `UiCommand::ApplyMediaData`.
        std::thread::Builder::new()
            .name("nex-media-refresh".into())
            .spawn(move || loop {
                // 500 ms poll fallback so a lost wake token only delays,
                // never stalls, the media view.
                let _ = media_notify_for_thread.recv_timeout(Duration::from_millis(500));
                if !media_dirty_for_thread.swap(false, Ordering::SeqCst) {
                    continue;
                }
                if media_inflight_for_thread.swap(true, Ordering::SeqCst) {
                    continue;
                }
                let (snapshot_tx, snapshot_rx) = std::sync::mpsc::channel();
                #[cfg(feature = "gpui-panel")]
                let started = crate::media::unix_millis();
                let inflight_for_snapshot = media_inflight_for_thread.clone();
                if std::thread::Builder::new()
                    .name("nex-media-snapshot".into())
                    .spawn(move || {
                        let state = crate::media::snapshot();
                        let json = serde_json::json!({ "media": state }).to_string();
                        let _ = snapshot_tx.send((state, json));
                        inflight_for_snapshot.store(false, Ordering::SeqCst);
                    })
                    .is_err()
                {
                    // Spawn failed (thread exhaustion) — release the flag so
                    // a later refresh can retry instead of wedging forever.
                    media_inflight_for_thread.store(false, Ordering::SeqCst);
                    continue;
                }
                // A hung WinRT call must not wedge the worker: abandon the
                // snapshot (and its thread) and try again on next refresh.
                let Ok((_media_state, json)) = snapshot_rx.recv_timeout(Duration::from_secs(3)) else {
                    crate::logging::warn("[nex] media snapshot timed out; skipping refresh");
                    // Flag stays set: the hung thread clears it when (if) its
                    // WinRT call returns. Clearing here would spawn a fresh
                    // thread into the same hung session every 3s — the exact
                    // pile-up this flag exists to prevent.
                    continue;
                };
                #[cfg(feature = "gpui-panel")]
                if publish_native_media {
                    super::gpui_host::publish_media(_media_state, started);
                }
                if let Ok(slot) = proxy_for_media.lock() {
                    if let Some(proxy) = slot.as_ref() {
                        let _ = proxy.send_event(UiCommand::ApplyMediaData(json));
                    }
                }
            })
            .ok();

        // Spawn a single persistent icon-prefetch thread. It loops,
        // draining the shared work slot and processing the latest batch.
        // Replacing the slot discards stale work, so rapid typing does not
        // accumulate icon extraction jobs.
        std::thread::Builder::new()
            .name("nex-icon-prefetch".into())
            .spawn(move || loop {
                let paths = match next_prefetch_step(
                    &prefetch_notify_for_thread,
                    &prefetch_work_for_thread,
                ) {
                    PrefetchStep::Batch(paths) => paths,
                    PrefetchStep::Idle => continue,
                    PrefetchStep::Stop => break,
                };
                // Visible-first streaming: decode the viewport head before
                // the tail, but keep all decoding off the runtime worker.
                // Re-check the work slot between phases so a superseding
                // keystroke can cancel stale, expensive shell extraction.
                const VIEWPORT_ROWS: usize = 8;
                let head_end = VIEWPORT_ROWS.min(paths.len());
                let decoded_head = crate::overlay::icons::prefetch_icon_paths(
                    &icon_cache_for_thread,
                    &paths[..head_end],
                );
                if !decoded_head.is_empty() {
                    if let Ok(slot) = proxy_for_thread.lock() {
                        if let Some(proxy) = slot.as_ref() {
                            let _ = proxy.send_event(UiCommand::ApplyIcons(decoded_head));
                        }
                    }
                }

                if paths.len() > head_end {
                    let stale_tail = matches!(
                        prefetch_work_for_thread.lock().as_deref(),
                        Ok(Some(_))
                    );
                    if !stale_tail {
                        let decoded_tail = crate::overlay::icons::prefetch_icon_paths(
                            &icon_cache_for_thread,
                            &paths[head_end..],
                        );
                        // Notify the host event loop that icons are now cached
                        // so it sends only the newly decoded icon data; the
                        // page patches the placeholder <img> elements that
                        // painted cold (no src).
                        if !decoded_tail.is_empty() {
                            if let Ok(slot) = proxy_for_thread.lock() {
                                if let Some(proxy) = slot.as_ref() {
                                    let _ = proxy.send_event(UiCommand::ApplyIcons(decoded_tail));
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        Ok(Self {
            inner: Arc::new(Inner {
                state: Arc::new(Mutex::new({
                    let mut s = ShimState::default();
                    s.theme = crate::overlay::platform::detect_system_theme();
                    s.accent_color = crate::overlay::platform::detect_accent_color();
                    s.into()
                })),
                icon_cache,
                is_running: Arc::new(AtomicBool::new(false)),
                proxy,
                stop_tx,
                stop_rx,
                prefetch_work,
                prefetch_notify_tx,
                media_dirty,
                media_notify_tx,
                #[cfg(feature = "gpui-panel")]
                media_controls,
            }),
        })
    }

    /// Post a command to the WebView host, if the event loop is up.
    fn post(&self, cmd: UiCommand) {
        let _ = self.post_if_ready(cmd);
    }

    fn post_if_ready(&self, cmd: UiCommand) -> bool {
        self.inner.proxy.lock().is_ok_and(|slot| {
            slot.as_ref().is_some_and(|proxy| proxy.send_event(cmd).is_ok())
        })
    }

    /// Mutate the shared state under the lock.
    fn with_state<F: FnOnce(&mut ShimState)>(&self, f: F) {
        if let Ok(mut s) = self.inner.state.lock() {
            f(&mut s);
        }
    }

    /// The shared overlay state. The host reads this to build the JSON
    /// snapshot it pushes to the WebView; the IPC handler writes the
    /// live `query`/`selected` values back here.
    pub fn shared_state(&self) -> Arc<SharedState> {
        self.inner.state.clone()
    }

    /// The slot the host fills with its event-loop proxy. Cloned into
    /// the `Boot`/`Host` bundle before the event loop starts.
    pub(crate) fn proxy_slot(&self) -> Arc<Mutex<Option<EventLoopProxy<UiCommand>>>> {
        self.inner.proxy.clone()
    }

    /// Shared `is_running` flag. Set to `true` by the runtime before
    /// starting the host; set to `false` by the host when its event
    /// loop exits; checked by the worker's [`run_message_pump`] loop.
    /// Signal the message pump to stop. The worker thread unblocks
    /// from its `recv` call immediately rather than waiting up to
    /// 50 ms for the next `is_running` poll.
    pub fn stop(&self) {
        let _ = self.inner.stop_tx.send(());
    }

    pub fn is_running(&self) -> Arc<AtomicBool> {
        self.inner.is_running.clone()
    }

    /// The shared icon cache. The WebView's `nexasset://` protocol
    /// resolves result-row icons through it.
    pub fn icon_cache(&self) -> Arc<IconCache> {
        self.inner.icon_cache.clone()
    }

    pub(crate) fn observe_context_capabilities(&self) {
        let weak = Arc::downgrade(&self.inner);
        crate::uninstall_registry::context::on_changed(move || {
            if let Some(inner) = weak.upgrade() {
                let shell = Self { inner };
                if shell.is_visible() { shell.post(UiCommand::ApplyContextCapabilities); }
            }
        });
    }

    pub(crate) fn apply_power_intent(
        &self,
        expected: super::power_menu::Snapshot,
        intent: super::power_menu::Intent,
    ) -> Option<super::power_menu::Action> {
        if !super::host::native_owner() { return None; }
        let mut state = self.inner.state.lock().ok()?;
        let current = state.power_snapshot()?;
        if current != expected { return None; }
        state.power_menu = current;
        // The visible GPUI owner picks up this revision on its existing tick.
        // The hidden Tao coordinator must not resize the native launcher.
        state.power_menu.apply(expected, intent)?
    }

    pub fn is_visible(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|s| s.visible)
            .unwrap_or(false)
    }

    pub fn is_chat_file_picker_active(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|s| s.chat_file_picker_open || s.chat_file_picker_pending)
            .unwrap_or(false)
    }

    /// Pending post-update version with unseen notes, if any.
    pub fn whats_new_pending(&self) -> Option<String> {
        self.inner
            .state
            .lock()
            .ok()
            .and_then(|s| s.whats_new_pending.clone())
    }

    pub fn has_focus(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|s| s.has_focus)
            .unwrap_or(false)
    }

    /// Returns the live overlay window handle.
    pub fn hwnd(&self) -> isize {
        self.inner
            .state
            .lock()
            .map(|s| s.hwnd)
            .unwrap_or(0)
    }

    pub fn show_and_focus(&self) {
        self.with_state(|s| {
            s.visible = true;
            // Don't claim has_focus here — the window hasn't been shown
            // yet (it's queued via UiCommand::Show and handled async on
            // the main thread).  If we set has_focus=true now, a rapid
            // second hotkey press (before WebView rebuild completes or
            // the page paints) will see "visible + focused" and toggle
            // the overlay closed before the user ever saw it.
            // WindowEvent::Focused(true) sets has_focus after the window
            // is actually shown and gains focus.
        });
        crate::overlay::hotkey::set_overlay_visible(true);
        self.post(UiCommand::Show);
    }

    pub fn focus_input_and_select_all(&self) {
        self.with_state(|s| s.has_focus = true);
        self.post(UiCommand::Show);
    }

    /// Focus the search input without toggling visibility.
    pub fn focus_search_input(&self) {
        self.post(UiCommand::FocusInput);
    }

    pub fn hide(&self) {
        self.with_state(|s| {
            s.visible = false;
            s.power_menu.reset();
            s.has_focus = false;
            s.set_query("");
            s.clear_rows();
            s.selected = 0;
            s.bento_view = false;
            s.placeholder_hint = None;
            s.status_text.clear();
            s.clear_completion();
        });
        crate::overlay::hotkey::set_overlay_visible(false);
        self.post(UiCommand::Hide);
    }

    pub fn hide_now(&self) {
        self.with_state(|s| {
            s.visible = false;
            s.power_menu.reset();
            s.has_focus = false;
            // Full cleanup, same as hide(): hide_now callers (settings
            // open, lock/sleep) do not reset the session afterwards, so a
            // stale query/rows/bento would still be on screen next show.
            s.set_query("");
            s.clear_rows();
            s.selected = 0;
            s.bento_view = false;
            s.placeholder_hint = None;
            s.status_text.clear();
            s.clear_completion();
        });
        crate::overlay::hotkey::set_overlay_visible(false);
        self.post(UiCommand::Hide);
    }

    pub fn hide_sync(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.hide_with_ack(HideAck::Restore(tx));
        let _ = rx.recv_timeout(Duration::from_millis(500));
    }

    /// Let the GPUI task await the actual hide without blocking the
    /// runtime worker or letting a late previous-app restore win.
    #[cfg(feature = "gpui-panel")]
    pub(crate) fn hide_for_settings(&self) -> async_channel::Receiver<super::gpui_host::settings::Foreground> {
        let (tx, rx) = async_channel::bounded(1);
        self.hide_with_ack(HideAck::Settings(tx));
        rx
    }

    fn hide_with_ack(&self, ack: HideAck) {
        self.with_state(|s| {
            s.visible = false;
            s.power_menu.reset();
            s.has_focus = false;
            s.set_query("");
            s.clear_rows();
            s.selected = 0;
            s.bento_view = false;
            s.placeholder_hint = None;
            s.status_text.clear();
            s.clear_completion();
        });
        crate::overlay::hotkey::set_overlay_visible(false);
        self.post(UiCommand::HideSync(ack));
    }

    /// Close the chat file picker without hiding the overlay. The host
    /// clears the flags and tells the page; no settle delay involved.
    pub fn cancel_chat_picker(&self) {
        self.post(UiCommand::ChatPickerCancel { dismiss_overlay: false });
    }

    pub fn query_text(&self) -> String {
        self.inner
            .state
            .lock()
            .map(|s| s.query.clone())
            .unwrap_or_default()
    }

    pub(crate) fn query_snapshot(&self) -> (String, QueryRevision) {
        let s = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (s.query.clone(), s.query_revision)
    }

    pub(crate) fn query_revision_for(&self, query: &str) -> Option<QueryRevision> {
        let s = self.inner.state.lock().ok()?;
        (s.query.trim() == query.trim()).then_some(s.query_revision)
    }

    pub(crate) fn replace_query_if_current(
        &self,
        source: QueryRevision,
        query: &str,
    ) -> Option<QueryRevision> {
        let revision = {
            let mut s = self.inner.state.lock().ok()?;
            if s.query_revision != source {
                return None;
            }
            s.set_query(query)
        };
        self.post(UiCommand::Apply);
        Some(revision)
    }

    #[cfg(feature = "gpui-panel")]
    pub(crate) fn queue_media_transport(&self, key: String, intent: crate::media::Transport) {
        if let Some(tx) = &self.inner.media_controls {
            // If the worker stalls, discard excess key repeat rather than
            // playing a long backlog after the launcher has closed.
            let _ = tx.try_send((key, intent));
        }
    }

    /// Request a now-playing media refresh. Only wakes the media worker —
    /// the snapshot runs off the event-loop thread and posts back ready
    /// JSON, so this never blocks the caller.
    pub fn refresh_media(&self) {
        self.inner
            .media_dirty
            .store(true, Ordering::SeqCst);
        let _ = self.inner.media_notify_tx.try_send(());
    }

    /// Forward a progress-window decision to the host (CIQ-79).
    pub fn set_indexing_progress(&self, action: crate::indexing_progress::ProgressWindowAction) {
        if action != crate::indexing_progress::ProgressWindowAction::None {
            self.post(UiCommand::IndexingProgress(action));
        }
    }

    pub fn set_status_text(&self, message: &str) {
        self.with_state(|s| s.status_text = message.to_string());
        self.post(UiCommand::ApplyStatus);
    }

    pub(crate) fn configure_dock_recovery(&self, enabled: bool) -> bool {
        self.post_if_ready(UiCommand::ConfigureDockRecovery(enabled))
    }

    pub(crate) fn native_dock_replacement_health(
        &self,
        now: std::time::Instant,
    ) -> super::shell_surface::recovery::Access {
        super::host::native_dock_replacement_health(&self.inner.state, now)
    }

    /// Enter or leave the dock resting mode.
    pub fn set_dock_mode(&self, on: bool) -> bool {
        self.post_if_ready(UiCommand::DockMode { on, retry_generation: None })
    }

    /// Publish the new snapshot to the current dock renderer.
    pub(crate) fn set_dock_groups(&self, snapshot: Arc<crate::dock_snapshot::DockSnapshot>) {
        self.post(UiCommand::DockGroups(super::host::DockPublication::new(snapshot)));
    }

    /// Decode these icons in the background. The dock has no search rows to
    /// queue them through, so it asks directly; a missing icon arrives on a
    /// later dock push.
    pub fn prefetch_icons(&self, paths: Vec<String>) {
        self.queue_icon_prefetch(paths);
    }

    /// The status line as the shell holds it, for tests that assert on what a
    /// failure reports.
    #[cfg(test)]
    pub fn status_text(&self) -> String {
        self.inner
            .state
            .lock()
            .map(|s| s.status_text.clone())
            .unwrap_or_default()
    }

    /// Clear the status line only while it still shows `message`, so a
    /// transient hint never wipes a newer, unrelated status.
    pub fn clear_status_text_if(&self, message: &str) {
        let mut cleared = false;
        self.with_state(|s| {
            if s.status_text == message {
                s.status_text.clear();
                cleared = true;
            }
        });
        if cleared {
            self.post(UiCommand::ApplyStatus);
        }
    }

    /// Set status text AND re-push the full state so the page re-renders
    /// (used when the status accompanies a visible UI change, e.g. pin
    /// toggles the bookmark icon on app rows).
    pub fn set_status_text_and_refresh(&self, message: &str) {
        self.with_state(|s| s.status_text = message.to_string());
        self.post(UiCommand::Apply);
    }

    pub fn set_hotkey_hint(&self, hotkey: &str) {
        self.with_state(|s| s.hotkey_hint = hotkey.to_string());
        self.post(UiCommand::Apply);
    }

    pub fn set_performance_tuning(
        &self,
        idle_cache_trim_ms: u32,
        active_memory_target_mb: u16,
        ui_warm_release_ms: u32,
    ) {
        self.with_state(|s| {
            s.idle_cache_trim_ms = idle_cache_trim_ms;
            s.active_memory_target_mb = active_memory_target_mb;
            s.ui_warm_release_ms = ui_warm_release_ms;
        });
        let max_entries =
            IconCache::icon_cache_capacity_from_memory_target(active_memory_target_mb);
        self.inner
            .icon_cache
            .reconfigure(max_entries, idle_cache_trim_ms);
    }

    pub fn set_game_mode_enabled(&self, enabled: bool) {
        self.with_state(|s| s.game_mode_enabled = enabled);
    }

    pub fn set_grid_view(&self, enabled: bool) {
        self.with_state(|s| s.grid_view = enabled);
        self.post(UiCommand::Apply);
    }

    pub fn set_compact_view(&self, enabled: bool) {
        self.with_state(|s| {
            if s.compact_view != enabled {
                s.power_menu.reset();
            }
            s.compact_view = enabled;
        });
        self.post(UiCommand::Apply);
    }

    /// Show clipboard history in bento grid view.
    pub fn show_clipboard_history(&self, rows: Vec<OverlayRow>) {
        {
            let Ok(mut s) = self.inner.state.lock() else { return };
            if !s.open_clipboard(rows) { return; }
        }
        self.post(UiCommand::Apply);
    }

    pub(crate) fn back_from_clipboard(&self, show: u64, revision: u64, query: &str) {
        let changed = self.inner.state.lock()
            .is_ok_and(|mut s| s.back_from_clipboard(show, revision, query));
        if changed { self.post(UiCommand::Apply); }
    }

    /// Drop search replies for the edit that opened the clipboard grid, but
    /// allow a new edit (even one returning to the same text) to replace it.
    pub(crate) fn clipboard_owns_current_query(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|s| s.clipboard_owns_current_query())
            .unwrap_or(false)
    }

    /// Current rows as pushed to the page (mirror of what the web UI
    /// renders). Runtime submit handling reads this for bento clicks —
    /// `current_rows` only tracks regular search results.
    pub fn rows(&self) -> Vec<OverlayRow> {
        self.inner
            .state
            .lock()
            .map(|s| s.rows.clone())
            .unwrap_or_default()
    }

    /// Set the command-mode autofill title (`None` clears it). Only
    /// re-renders when the value actually changed so per-keystroke
    /// updates stay cheap.
    pub(crate) fn set_completion_for(&self, source: QueryRevision, title: Option<&str>) {
        let changed = self
            .inner
            .state
            .lock()
            .map(|mut s| s.set_completion_for(source, title))
            .unwrap_or(false);
        if changed {
            self.post(UiCommand::Apply);
        }
    }

    /// Exit bento grid view and return to normal search.
    pub fn exit_bento_view(&self) {
        self.with_state(|s| {
            s.bento_view = false;
            s.clear_rows();
        });
        self.post(UiCommand::Apply);
    }

    /// Set whether a new update is available (shows/hides update notice).
    pub fn set_update_available(&self, available: bool) {
        self.with_state(|s| s.update_available = available);
        self.post(UiCommand::Apply);
    }

    pub fn set_panel_background(&self, background: crate::config::PanelBackground) {
        self.with_state(|s| s.panel_background = background);
        self.post(UiCommand::Apply);
    }

    /// Arm the post-update What's New entry point for `version`.
    pub fn set_whats_new_pending(&self, version: String) {
        self.with_state(|s| s.whats_new_pending = Some(version));
        self.post(UiCommand::Apply);
    }

    /// Clear the pending version (viewed/dismissed) — the update notice
    /// returns to its normal update-available behavior.
    pub fn clear_whats_new_pending(&self) {
        self.with_state(|s| s.whats_new_pending = None);
        self.post(UiCommand::Apply);
    }

    /// Push fetched What's New content JSON into the open view.
    pub fn push_whats_new(&self, json: String) {
        self.post(UiCommand::ApplyWhatsNew(json));
    }

    /// Push chat config and response deltas without rebuilding search state.
    pub fn push_chat(&self, json: String) {
        // A pending action is the one chat message that must keep the overlay
        // on screen: it is the only surface that can approve or cancel it, so
        // losing focus to another app must not dismiss it.
        if let Some(pending) = pending_action_state(&json) {
            self.with_state(|s| {
                if pending && !s.chat_action_pending {
                    s.power_menu.reset();
                }
                s.chat_action_pending = pending;
            });
        }
        self.post(UiCommand::ChatData(json));
    }

    pub fn set_hotkey_issue_active(&self, active: bool) {
        self.with_state(|s| s.hotkey_issue_active = active);
        self.post(UiCommand::Apply);
    }

    pub fn trim_runtime_memory(&self) {
        let _ = self.inner.icon_cache.trim_unused();
    }

    /// Drop decoded icons from memory and disk; the next result set
    /// re-extracts them. Returns `(memory_entries, disk_entries)`.
    pub fn clear_icon_cache(&self) -> (usize, usize) {
        self.inner.icon_cache.clear_all()
    }

    pub fn show_placeholder_hint(&self, message: &str) {
        self.with_state(|s| s.placeholder_hint = Some(message.to_string()));
        self.post(UiCommand::Apply);
    }

    pub fn clear_placeholder_hint(&self) {
        self.with_state(|s| s.placeholder_hint = None);
        self.post(UiCommand::Apply);
    }

    pub fn clear_query_text(&self) {
        self.with_state(|s| {
            s.set_query("");
        });
        self.post(UiCommand::Apply);
    }

    /// Signal the host event loop to exit cleanly (tray Quit).
    pub fn quit_if_running(&self) {
        self.post(UiCommand::Quit);
    }
    #[cfg(not(feature = "gpui-panel"))]
    pub fn open_settings(&self, snapshot: String) {
        self.post(UiCommand::OpenSettings { snapshot });
    }
    #[cfg(not(feature = "gpui-panel"))]
    pub fn settings_save_result(&self, json: String) {
        self.post(UiCommand::SettingsSaveResult { json });
    }
    #[cfg(not(feature = "gpui-panel"))]
    pub fn settings_hotkey_recorded(&self, combo: String) {
        self.post(UiCommand::SettingsHotkeyRecorded { combo });
    }

    pub(crate) fn begin_app_library(&self) {
        self.with_state(|s| {
            s.clear_rows();
            s.set_query("");
            s.clear_completion();
            s.power_menu.reset();
            s.app_library = Some(AppPage::default());
            s.selected = 0;
            s.status_text = "Loading apps…".into();
            s.placeholder_hint = Some("Search all apps".into());
            s.content_pending = false;
            s.quick_launch_visible = false;
            s.bento_view = false;
        });
        self.show_and_focus();
    }

    pub(crate) fn app_library(&self) -> Option<AppPage> {
        self.inner.state.lock().ok()?.app_library
    }

    pub(crate) fn adjacent_app_page(&self, revision: u64, forward: bool) -> Option<usize> {
        let s = self.inner.state.lock().ok()?;
        if !s.gpui_snapshot_is_current(revision, &s.query) { return None; }
        s.app_library?.adjacent(forward)
    }

    pub(crate) fn set_app_page(
        &self,
        rows: &[OverlayRow],
        source: QueryRevision,
        page: AppPage,
        message: &str,
    ) -> bool {
        self.publish_rows(rows, 1, source, Some((page, message)))
    }

    pub(crate) fn set_results(
        &self,
        rows: &[OverlayRow],
        selected_index: usize,
        source: QueryRevision,
    ) -> bool {
        self.publish_rows(rows, selected_index, source, None)
    }

    fn publish_rows(
        &self,
        rows: &[OverlayRow],
        selected_index: usize,
        source: QueryRevision,
        library: Option<(AppPage, &str)>,
    ) -> bool {
        let quick_launch_icons = {
            let Ok(mut s) = self.inner.state.lock() else { return false };
            if s.app_library.is_some() != library.is_some() || !s.replace_rows(rows, source) {
                return false;
            }
            s.selected = selected_index.min(s.rows.len().saturating_sub(1));
            if let Some((page, message)) = library {
                s.app_library = Some(page);
                s.status_text = message.to_string();
            } else {
                s.placeholder_hint = None;
            }
            // Any regular results push replaces the clipboard bento grid —
            // leaving the flag on would render plain rows inside the grid
            // layout (the "bento stuck" broken-UI bug).
            s.bento_view = false;
            // Update quick_launch_visible based on whether we're showing Quick Launch rows
            s.quick_launch_visible = rows.iter().any(|r| r.role == crate::overlay::model::OverlayRowRole::QuickLaunch);
            s.quick_launch_items.iter()
                .filter(|item| item.is_pinned)
                .map(|item| item.icon_path.clone())
                .collect::<Vec<_>>()
        };
        // Queue result icons first, then pinned icons for the compact bar.
        // Extraction stays on the prefetch thread, away from input handling.
        let mut icon_paths: Vec<String> = rows
            .iter()
            .map(|row| row.icon_path.clone())
            .filter(|path| !path.is_empty())
            .collect();
        icon_paths.extend(quick_launch_icons);
        self.queue_icon_prefetch(icon_paths);
        self.post(UiCommand::Apply);
        true
    }

    /// Set Quick Launch items for idle state display.
    pub fn set_quick_launch_items(&self, items: Vec<QuickLaunchItem>) {
        let pinned_icon_paths: Vec<String> = items
            .iter()
            .filter(|item| item.is_pinned)
            .map(|item| item.icon_path.clone())
            .filter(|path| !path.is_empty())
            .collect();
        let mut icon_paths = pinned_icon_paths.clone();
        self.with_state(|s| {
            icon_paths.extend(
                s.rows
                    .iter()
                    .map(|row| row.icon_path.clone())
                    .filter(|path| !path.is_empty()),
            );
            s.replace_quick_launch_items(items);
        });
        self.queue_icon_prefetch(icon_paths);
        let warm_pinned_icons: Vec<String> = pinned_icon_paths
            .into_iter()
            .filter(|path| self.inner.icon_cache.png_bytes_cached(path).is_some())
            .collect();
        if !warm_pinned_icons.is_empty() {
            self.post(UiCommand::ApplyIcons(warm_pinned_icons));
        }
    }

    fn queue_icon_prefetch(&self, paths: Vec<String>) {
        if let Ok(mut slot) = self.inner.prefetch_work.lock() {
            *slot = Some(paths);
        }
        let _ = self.inner.prefetch_notify_tx.try_send(());
    }

    /// Mark first-show content as still incoming (deferred Quick Launch).
    /// The page holds its instant idle reveal until the rows land.
    pub fn set_content_pending(&self, pending: bool) {
        self.with_state(|s| {
            s.content_pending = pending;
        });
    }

    /// Get current Quick Launch items.
    pub fn quick_launch_items(&self) -> Vec<QuickLaunchItem> {
        self.inner
            .state
            .lock()
            .map(|s| s.quick_launch_items.clone())
            .unwrap_or_default()
    }

    /// Check if Quick Launch is currently visible.
    pub fn is_quick_launch_visible(&self) -> bool {
        self.inner
            .state
            .lock()
            .map(|s| s.quick_launch_visible)
            .unwrap_or(false)
    }

    pub fn set_selected_index(&self, selected_index: usize) {
        let clamped = if let Ok(mut s) = self.inner.state.lock() {
            let idx = selected_index.min(s.rows.len().saturating_sub(1));
            s.selected = idx;
            idx
        } else {
            return;
        };
        self.post(UiCommand::SelectChanged(clamped));
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.inner
            .state
            .lock()
            .ok()
            .and_then(|s| if s.rows.is_empty() { None } else { Some(s.selected) })
    }

    pub(crate) fn resolve_result_action(&self, request: super::result_context::ResultActionRequest) -> Option<OverlayEvent> {
        self.inner.state.lock().ok()?.resolve_result_action(request)
    }

    pub(crate) fn select_gpui_row(
        &self,
        revision: u64,
        index: usize,
        query: &str,
    ) -> Option<GpuiRowTarget> {
        self.inner.state.lock().ok()?.select_gpui_row(revision, index, query)
    }

    pub(crate) fn gpui_result_pin_is_current(
        &self,
        revision: u64,
        index: usize,
        query: &str,
        target: &str,
    ) -> bool {
        self.inner.state.lock().is_ok_and(|state| {
            state.gpui_result_pin_is_current(revision, index, query, target)
        })
    }

    /// Drain `event_rx` and call `on_event` for each event. Loops
    /// while `is_running` is `true`; the host flips it to `false` when
    /// the event loop exits.
    ///
    /// Designed to be called from a **worker thread** so the host's
    /// event loop on the main thread is unblocked.
    pub fn run_message_pump<F>(
        &self,
        event_rx: &Receiver<OverlayEvent>,
        is_running: &Arc<AtomicBool>,
        mut on_event: F,
    ) -> Result<(), String>
    where
        F: FnMut(OverlayEvent),
    {
        let stop_rx = self.inner.stop_rx.clone();
        // Periodic tick so the loop rechecks `is_running` even when
        // `stop_rx` fails to wake from `select!` (observed on shutdown
        // after overlay stop + hotkey listener drop).
        let tick = crossbeam_channel::tick(Duration::from_millis(250));
        while is_running.load(Ordering::SeqCst) {
            crossbeam_channel::select! {
                recv(event_rx) -> event => {
                    match event {
                        Ok(ev) => on_event(ev),
                        Err(_) => break,
                    }
                }
                recv(stop_rx) -> _ => break,
                recv(tick) -> _ => on_event(OverlayEvent::Tick),
            }
        }
        Ok(())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.is_running.store(false, Ordering::SeqCst);
    }
}

/// Read `chatActionPending` out of a chat update without parsing the whole
/// message again.
///
/// Returns `Some(true)` when a card is waiting, `Some(false)` when the turn
/// produced a terminal update, and `None` for updates that say nothing about
/// it — so unrelated chat traffic cannot clear the flag by accident.
fn pending_action_state(json: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    if value.get("chatActionPending").is_some() {
        return Some(true);
    }
    // The card is answered or the turn ended.
    for key in ["chatDone", "chatError", "chatCancelled"] {
        if value.get(key).is_some() {
            return Some(false);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{next_prefetch_step, PrefetchStep};
    use crossbeam_channel::bounded;
    use std::sync::Mutex;

    #[test]
    fn a_queued_batch_is_taken_without_polling() {
        let (notify, rx) = bounded::<()>(1);
        let work = Mutex::new(Some(vec!["C:/a.lnk".to_string()]));
        notify.try_send(()).unwrap();

        match next_prefetch_step(&rx, &work) {
            PrefetchStep::Batch(paths) => assert_eq!(paths, vec!["C:/a.lnk".to_string()]),
            _ => panic!("a stored batch must be decoded"),
        }
        // The slot was drained, so a second token with nothing queued is idle
        // rather than a repeat of the same work.
        notify.try_send(()).unwrap();
        assert!(matches!(
            next_prefetch_step(&rx, &work),
            PrefetchStep::Idle
        ));
    }

    #[test]
    fn an_empty_batch_is_idle_not_work() {
        let (notify, rx) = bounded::<()>(1);
        let work = Mutex::new(Some(Vec::new()));
        notify.try_send(()).unwrap();
        assert!(matches!(
            next_prefetch_step(&rx, &work),
            PrefetchStep::Idle
        ));
    }

    #[test]
    fn a_dropped_shell_ends_the_thread() {
        // No senders left means no batch can ever arrive; the old loop would
        // have woken twenty times a second forever to discover that.
        let (notify, rx) = bounded::<()>(1);
        drop(notify);
        let work = Mutex::new(None);
        assert!(matches!(
            next_prefetch_step(&rx, &work),
            PrefetchStep::Stop
        ));
    }
}
