#[cfg(target_os = "windows")]
mod all_apps;
#[cfg(target_os = "windows")]
mod dock_inventory;
#[cfg(any(target_os = "windows", test))]
mod startup_registration;
#[cfg(target_os = "windows")]
use std::cell::RefCell;
#[cfg(target_os = "windows")]
use std::rc::Rc;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(target_os = "windows")]
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

use crate::clipboard_history;
#[cfg(target_os = "windows")]
use crate::config::Config;
#[cfg(target_os = "windows")]
use crate::core_service::CoreService;
#[cfg(target_os = "windows")]
use crate::overlay_state::{HotkeyAction, OverlayState};
#[cfg(target_os = "windows")]
use crate::plugin_sdk::PluginRegistry;
#[cfg(target_os = "windows")]
use crate::query_dsl::ParsedQuery;
#[cfg(target_os = "windows")]
use crate::runtime::{log_info, log_warn, RuntimeError};
#[cfg(target_os = "windows")]
use crate::model::SearchItem;
#[cfg(target_os = "windows")]
use crate::runtime_actions::{
    execute_action_selection, launch_overlay_selection, power_confirmation_results,
    should_suppress_failed_uninstall, uninstall_confirmation_results,
};
#[cfg(target_os = "windows")]
use crate::runtime_hotkey::{should_suppress_hotkey_for_game_mode, toggle_game_mode_from_tray};
#[cfg(target_os = "windows")]
use crate::runtime_index::{
    config_file_modified_time, maybe_apply_background_index_refresh,
    maybe_apply_runtime_config_reload, start_background_index_refresh, BackgroundIndexRefresh,
    RuntimeConfigWatcher,
};
#[cfg(target_os = "windows")]
use crate::runtime_overlay_rows::{
    filter_suppressed_uninstall_results, overlay_rows, overlay_rows_ext,
    reconcile_suppressed_uninstall_titles, result_row, set_idle_overlay_state,
    set_status_row_overlay_state, set_status_row_overlay_state_for_query,
    track_uninstall_title_suppression, uninstall_target_title_from_action_title,
    ConfirmationKind, PendingConfirmation,
    ACTION_POWER_CANCEL_ID, ACTION_POWER_CONFIRM_ID,
    ACTION_UNINSTALL_CANCEL_ID, ACTION_UNINSTALL_CONFIRM_ID,
    STATUS_ROW_NO_COMMAND_RESULTS, STATUS_ROW_NO_RESULTS, STATUS_ROW_TYPE_TO_SEARCH,
};
#[cfg(target_os = "windows")]
use crate::runtime_process::{
    acquire_single_instance_guard, hotkey_registration_recovery_message,
    hotkey_registration_status_text,
};
#[cfg(target_os = "windows")]
use crate::runtime_search_session::{
    maybe_expand_uninstall_quick_shortcut, result_limit_for_query, OverlaySearchSession,
};
#[cfg(target_os = "windows")]
use crate::search_worker::SearchWorker;

#[cfg(target_os = "windows")]
use crate::overlay::host::Host;
#[cfg(target_os = "windows")]
use crate::overlay::model::{QueryRevision, command_completion_suffix};
#[cfg(target_os = "windows")]
use crate::overlay::hotkey::HotkeyListener;
#[cfg(target_os = "windows")]
use crate::overlay::{
    signal_existing_instance_show, NativeOverlayShell, OverlayEvent, OverlayRow, OverlayRowRole,
};
#[cfg(target_os = "windows")]
use crate::overlay::tray::TrayPump;

/// Gate to prevent overlapping hotkey re-registration attempts.
/// The re-registration thread sets this while it's starting a new listener,
/// and the dead-thread recovery path skips its check while this is true.
static RE_REGISTERING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set to `true` when any quit path is taken (ExternalQuit, TrayQuit,
/// power restart).  Prevents the dead-thread recovery from restarting the
/// hotkey listener during teardown — the restart race is what triggers
/// the tao "cannot move state from Destroyed" panic.
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "windows")]
pub(crate) fn run_windows_runtime(
    startup_started_at: Instant,
    runtime_config: Config,
    service: CoreService,
    startup_notice: Option<String>,
) -> Result<(), RuntimeError> {
    let service = Arc::new(RwLock::new(service));

    // The service starts empty so the hotkey is ready immediately. Fill the
    // search cache off-thread — paying that cost on the user's first keystroke
    // is what made startup feel slow. Quick Launch reads SQLite directly and is unaffected.
    {
        let service = Arc::clone(&service);
        let scheduled_at = Instant::now();
        let _ = std::thread::Builder::new()
            .name("nex-store-load".into())
            .spawn(move || {
                // Where the first search's 1.7 s went: this thread is spawned before
                // the panel is armed, so either it starts late or it waits for a
                // lock. The two numbers separate those, and both are cheap.
                log_info(&format!(
                    "[nex] store load: thread up after {}ms",
                    scheduled_at.elapsed().as_millis()
                ));
                let lock_started = Instant::now();
                match service.read() {
                    Ok(guard) => {
                        log_info(&format!(
                            "[nex] store load: service lock after {}ms",
                            lock_started.elapsed().as_millis()
                        ));
                        match guard.reload_cache_from_store() {
                            Ok(count) => log_info(&format!("[nex] startup cache loaded items={count}")),
                            Err(error) => {
                                log_warn(&format!("[nex] startup cache load failed: {error}"));
                            }
                        }
                    }
                    Err(_) => log_warn("[nex] startup cache load skipped (service lock poisoned)"),
                }
            });
    }

    // The UI never indexes. The indexer owns discovery and Tantivy, and the
    // snapshot sync below mirrors its published set. First-run indexing and
    // the progress window are indexer concerns now.
    let cached_items = {
        let guard = service.read().unwrap_or_else(|e| e.into_inner());
        guard.cached_items_len()
    };
    log_info(&format!(
        "[nex] startup cached_items={cached_items} (async index sync scheduled, ui process)"
    ));
    let background_index_refresh = start_background_index_refresh(
        &service,
        &runtime_config,
        cached_items == 0,
        startup_started_at,
    );

    let plugin_registry = PluginRegistry::load_from_config(&runtime_config);
    for warning in &plugin_registry.load_warnings {
        log_warn(&format!("[nex] plugin_warning {warning}"));
    }
    log_info(&format!(
        "[nex] plugins loaded provider_items={} action_items={}",
        plugin_registry.provider_items.len(),
        plugin_registry.action_items.len()
    ));

    unsafe {
        let _ = windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }

    let skip_startup = std::env::var_os(startup_registration::SKIP_ENV);
    let Some(_single_instance) = startup_registration::sync_for_owner(
        acquire_single_instance_guard(),
        skip_startup.as_deref(),
        || {
            if let Ok(exe) = std::env::current_exe()
                && let Err(error) = crate::startup::set_enabled(runtime_config.launch_at_startup, &exe)
            {
                log_warn(&format!("[nex] startup sync warning: {error}"));
            }
        },
    )
    .map_err(RuntimeError::Overlay)? else {
        let _ = signal_existing_instance_show(&[]);
        log_info("[nex] runtime already active; signaled existing instance");
        return Ok(());
    };

    let overlay_state = OverlayState::default();
    let overlay = NativeOverlayShell::create().map_err(RuntimeError::Overlay)?;
    overlay.set_hotkey_hint(&runtime_config.hotkey);
    overlay.set_performance_tuning(
        runtime_config.idle_cache_trim_ms,
        runtime_config.active_memory_target_mb,
        runtime_config.ui_warm_release_ms,
    );
    overlay.set_game_mode_enabled(runtime_config.game_mode_enabled);
    overlay.set_grid_view(runtime_config.grid_view);
    overlay.set_compact_view(!runtime_config.view_mode.shows_idle_feed());
    overlay.set_panel_background(runtime_config.panel_background);
    log_info("[nex] native overlay shell initialized (hidden)");
    log_info(&format!(
        "[nex] startup_phase phase=overlay_ready elapsed_ms={}",
        startup_started_at.elapsed().as_millis()
    ));

    // Build the event channel that the WebView host's IPC handler
    // (and the hotkey listener / tray) write to, and the runtime
    // worker thread reads from.
    let (event_tx, event_rx) = crossbeam_channel::unbounded::<OverlayEvent>();

    // Watch for releases for as long as this process lives, not once at startup.
    //
    // Nex is a background app: a user can run it for a week without restarting,
    // and a check that only runs at startup means a release published on day one
    // is not seen until day seven. The thread below asks once now, then every
    // UPDATE_CHECK_INTERVAL, and pushes only when the answer changes.
    let event_tx_for_update = event_tx.clone();
    std::thread::Builder::new()
        .name("nex-update-watch".into())
        .spawn(move || {
            // A test hook, in the style of `NEX_TEST_SHOW`: the strip's update button
            // only exists while a release is actually pending, and waiting for one to
            // be published is not a way to check a strip. `NEX_FORCE_UPDATE=<version>`
            // reports that version and makes no network call at all.
            let forced = std::env::var("NEX_FORCE_UPDATE")
                .ok()
                .map(|version| version.trim().to_string())
                .filter(|version| !version.is_empty());
            if let Some(version) = forced.as_deref() {
                crate::runtime::log_warn(&format!(
                    "[nex] NEX_FORCE_UPDATE={version}: the update watch is reporting a release that may not exist"
                ));
            }
            loop {
                if let Some(version) = forced.clone() {
                    let _ = event_tx_for_update.send(OverlayEvent::UpdateAvailable {
                        available: true,
                        latest: Some(version),
                    });
                    std::thread::sleep(crate::updater::check_interval());
                    continue;
                }
                // A failed check is not "up to date". At startup that is worth
                // reporting (the state has to be seeded); afterwards it is not,
                // because the last known answer is better than clearing the pill
                // over one unreachable minute.
                match crate::updater::check_update_available(crate::updater::UpdateChannel::Stable) {
                    crate::updater::UpdateCheck::Available { version } => {
                        if crate::updater::should_push(crate::updater::last_pushed(), true) {
                            let _ = event_tx_for_update
                                .send(OverlayEvent::UpdateAvailable { available: true, latest: Some(version.clone()) });
                            crate::updater::note_pushed(true);
                            crate::runtime::log_info(&format!("[nex] update available: v{version}"));
                        }
                    }
                    crate::updater::UpdateCheck::UpToDate { latest } => {
                        if crate::updater::should_push(crate::updater::last_pushed(), false) {
                            let _ = event_tx_for_update
                                .send(OverlayEvent::UpdateAvailable { available: false, latest: Some(latest.clone()) });
                            crate::updater::note_pushed(false);
                            crate::runtime::log_info(&format!("[nex] up to date (v{latest})"));
                        }
                    }
                    crate::updater::UpdateCheck::Failed { reason } => {
                        if crate::updater::last_pushed().is_none() {
                            // Nothing has been reported yet, so say the truth
                            // rather than letting a broken updater look current.
                            crate::runtime::log_warn(&format!("[nex] update check failed: {reason}"));
                            let _ = event_tx_for_update
                                .send(OverlayEvent::UpdateAvailable { available: false, latest: None });
                            crate::updater::note_pushed(false);
                        } else {
                            crate::runtime::log_warn(&format!(
                                "[nex] update check failed, keeping the last answer: {reason}"
                            ));
                        }
                    }
                }
                crate::updater::note_check_finished(Instant::now());
                let interval = crate::updater::check_interval();
                let jitter = crate::updater::check_jitter_ms(std::process::id() as u64, interval);
                std::thread::sleep(interval + Duration::from_millis(jitter));
            }
        })
        .ok();

    // Post-update hook: if the app was updated since the user last saw
    // release notes, arm the What's New entry point (once per version).
    if let Some(pending) = crate::whats_new::check_pending() {
        log_info(&format!("[nex] whats-new pending for v{pending}"));
        overlay.set_whats_new_pending(pending);
    }

    // The power popup is initialized by the overlay host after its own
    // WebView2 build completes (host.rs) — never here. WebView2 env
    // creation is not concurrency-safe across threads sharing the same
    // user-data folder; building the popup's env in parallel with the
    // host's eager overlay webview can hang one and fail the other
    // (E_INVALIDARG), wedging the host loop before it starts dispatching
    // UiCommands. The host serializes the two builds on one thread.

    // Install a console Ctrl+C handler so `nex --foreground` can be
    // stopped from the terminal. The handler sends ExternalQuit down
    // the same channel the tray uses. Only effective when a console
    // is present (AttachConsole succeeded in main.rs).
    crate::console_signal::install(event_tx.clone());

    // The strip and the tray are two presenters of one menu, and only one of them
    // should be on screen. The tray is the fallback: it stays while the strip is
    // switched off, because a user who turned the bar off would otherwise have no way
    // back to settings or quit. The choice is made per launch and re-made when the
    // setting changes, so it can never leave both surfaces off.
    let tray_client = crate::overlay::tray::TrayClient {
        event_tx: event_tx.clone(),
        config_path: runtime_config.config_path.to_string_lossy().to_string(),
        game_mode_enabled: runtime_config.game_mode_enabled,
        // No strip at launch means a tray from the start; with a strip enabled
        // this stays off until the tick proves the bar is really on screen. The
        // tick re-evaluates it, so an enabled bar that failed to reserve its edge
        // does not retire the tray too.
        visible: !runtime_config.bar_enabled,
    };

    let tray = TrayPump::start(tray_client)
        .map_err(|e| RuntimeError::Overlay(format!("tray updater thread: {e}")))?;

    // Register the global hotkey on its own OS thread, sending
    // `OverlayEvent::hotkey(id)` to the shared event channel.
    let hotkey_listener: Arc<Mutex<Option<HotkeyListener>>> = Arc::new(Mutex::new(None));
    let hotkey_issue_status: Option<String> =
        match HotkeyListener::start(&runtime_config.hotkey, event_tx.clone()) {
            Ok(listener) => {
                log_info(&format!(
                    "[nex] hotkey registered native_id=1 hotkey={} listener_thread_id={}",
                    runtime_config.hotkey,
                    listener
                        .thread_id()
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| "unknown".to_string())
                ));
                overlay.set_hotkey_issue_active(false);
                *hotkey_listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
                None
            }
            Err(error) => {
                let recovery_message = hotkey_registration_recovery_message(
                    &runtime_config.hotkey,
                    &runtime_config.config_path,
                );
                let suggested = crate::settings::suggested_hotkey_presets(
                    &runtime_config.hotkey,
                    3,
                )
                .join("|");
                log_warn(&format!(
                    "[nex] hotkey_registration_issue hotkey={} suggestions={} error={:?}",
                    runtime_config.hotkey, suggested, error
                ));
                log_warn(&format!("[nex] {recovery_message}"));
                overlay.set_hotkey_issue_active(true);
                let status = hotkey_registration_status_text(&runtime_config.hotkey);
                overlay.set_status_text(&status);
                Some(status)
            }
        };

    // A settings problem is reported the same way a failed launch is: in the panel,
    // on the next open, rather than only in the log. A hotkey problem outranks it,
    // because that one blocks using the app at all.
    if let Some(notice) = startup_notice.as_deref() {
        if hotkey_issue_status.is_none() {
            overlay.set_status_text(notice);
        }
    }

    log_info(&format!(
        "[nex] startup_phase phase=hotkey_ready elapsed_ms={} hotkey={}",
        startup_started_at.elapsed().as_millis(),
        runtime_config.hotkey
    ));
    log_info("[nex] event loop running (native overlay)");

    let shared_config = Arc::new(RwLock::new(runtime_config.clone()));
    let shared_plugin_registry = Arc::new(RwLock::new(plugin_registry.clone()));

    // The worker blocks on the initial store load rather than sampling for it,
    // so it needs the handle the load signals through.
    let cache_ready = {
        let guard = service.read().unwrap_or_else(|e| e.into_inner());
        guard.cache_ready()
    };
    let search_worker = SearchWorker::new(
        service.clone(),
        cache_ready,
        shared_config.clone(),
        shared_plugin_registry.clone(),
        event_tx.clone(),
    );

    let max_results = runtime_config.max_results as usize;
    let config_dirty = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let dirty = Arc::clone(&config_dirty);
        let wake = event_tx.clone();
        crate::config_watch::spawn(runtime_config.config_path.as_path(), move || {
            dirty.store(true, std::sync::atomic::Ordering::Release);
            // Tick wakes the event loop, which runs the reload check.
            let _ = wake.send(OverlayEvent::Tick);
        });
    }
    let config_watcher = RuntimeConfigWatcher {
        path: runtime_config.config_path.clone(),
        last_checked: Instant::now(),
        last_modified: config_file_modified_time(runtime_config.config_path.as_path()),
        dirty: config_dirty,
    };

/// The Quick Launch rows read once at spawn, so the panel's idle view has
/// something to draw before its first real load.
///
/// `try_read` on purpose: a cold index still holds the pinned rows, and an empty
/// idle list on the first frame is better than a spawn that blocks the worker
/// behind the indexer. The panel's own load replaces this, so it is a seed and
/// not a second source of truth.
fn seeded_quick_launch_items(
    service: &std::sync::Arc<std::sync::RwLock<crate::core_service::CoreService>>,
    config: &crate::config::Config,
) -> Vec<crate::overlay::model::QuickLaunchItem> {
    let pinned = pins_that_still_resolve(&config.quick_launch.pinned);
    if pinned.is_empty() {
        return Vec::new();
    }
    let Ok(guard) = service.try_read() else {
        // The index is busy this instant. The rows arrive with the panel's own load
        // instead; said out loud because an empty idle list is otherwise
        // indistinguishable from a pin list that failed to resolve.
        crate::runtime::log_info("[nex] quick_launch seed skipped: index busy");
        return Vec::new();
    };
    let db = guard.db_ref();
    match crate::index_store::get_quick_launch_items(&db, &pinned, 0, false) {
        Ok(items) => {
            let items: Vec<_> = items
                .into_iter()
                .map(|row| quick_launch_item(row, config))
                .collect();
            crate::runtime::log_info(&format!("[nex] quick_launch seeded n={}", items.len()));
            items
        }
        Err(error) => {
            log_warn(&format!("[nex] quick_launch seed failed: {error}"));
            Vec::new()
        }
    }
}

    // Build the WebView host. The tao event loop runs on the main
    // thread (it cannot be created off the main thread), reading from
    // the shared state and writing events to the `event_tx` channel.
    let shared_state = overlay.shared_state();
    let proxy_slot = overlay.proxy_slot();
    let is_running = overlay.is_running();
    let icon_cache = overlay.icon_cache();
    is_running.store(true, std::sync::atomic::Ordering::SeqCst);
    let host = Host {
        state: shared_state,
        proxy_slot,
        icon_cache: icon_cache.clone(),
        event_tx: event_tx.clone(),
        is_running: is_running.clone(),
    };

    // Diagnostic: if `--test-show` was passed, post a synthetic
    // `OverlayEvent::hotkey(1)` 2 s after the WebView host event loop
    // is about to start. This exercises the full show/hide path
    // without depending on a physical keyboard, so the build is
    // verifiable in a CI / scripted environment.
    let test_show = matches!(
        std::env::var("NEX_TEST_SHOW").as_deref(),
        Ok("1") | Ok("true")
    );
    if test_show {
        let tx = event_tx.clone();
        std::thread::Builder::new()
            .name("nex-test-show".into())
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let _ = tx.send(OverlayEvent::hotkey(1));
            })
            .map_err(|e| RuntimeError::Overlay(format!("test-show thread: {e}")))?;
    }

    // Bundle the runtime's mutable state into a struct that the
    // worker thread owns. The worker thread runs the message pump
    // loop and calls `on_event` for every event from the channel.
    // The bar is spawned whether or not the setting starts out on: one owner of
    // the window's lifetime is easier to be sure of than a thread started later
    // from somewhere else, and it idles on the channel until it is wanted.
    //
    // The bar builds its own page, on its own thread, under the process-wide
    // environment lock: creating it here blocked the UI for 7.7 s on the first bar.
    //
    // Read the Quick Launch list once, now, rather than waiting for the panel's
    // first search: the worker's list is empty until then, and the idle view would
    // open empty on a machine that has pins.
    let seeded_quick_launch = seeded_quick_launch_items(&service, &runtime_config);
    let shell_mode = crate::overlay::shell_surface::ShellMode::detect(runtime_config.bar_enabled);
    let (bar, bar_join) = crate::overlay::bar::spawn(
        crate::overlay::bar::BarConfig {
            enabled: runtime_config.bar_enabled,
            game_mode: runtime_config.game_mode_enabled,
            dock_auto_hide: runtime_config.dock_auto_hide,
            update: None,
            background: runtime_config.panel_background,
            theme: crate::overlay::platform::detect_system_theme(),
        },
        // The strip's own channel back into the runtime: a bar action becomes the
        // same OverlayEvent the tray and the hotkey send, so the bar cannot invent
        // a second meaning for "open settings" or "show the panel".
        event_tx.clone(),
    );
    let (taskbar, taskbar_join) =
        match crate::overlay::taskbar::spawn(tray.guard.clone()) {
            Ok((sender, join)) => (Some(sender), Some(join)),
            Err(error) => {
                crate::logging::warn(&format!(
                    "[nex][taskbar] worker thread unavailable; taskbar gate is inactive: {error}"
                ));
                (None, None)
            }
        };
    let worker = RuntimeWorker {
        overlay: overlay.clone(),
        service: service.clone(),
        runtime_config,
        shared_config,
        shared_plugin_registry,
        background_index_refresh,
        plugin_registry,
        search_worker,
        overlay_state,
        max_results,
        config_watcher,
        current_results: Vec::new(),
        current_rows: Vec::new(),
        current_rows_source: QueryRevision::default(),
        library: all_apps::Library::default(),
        bar_update: None,
        last_tray_visible: None,
        dock: Default::default(),
        dock_status: "off",
        last_dock_scan: None,
        dock_inventory: None,
        shell_mode,
        dock_snapshot: None,
        icon_cache: icon_cache.clone(),
        tray,
        suppressed_uninstall_titles: Vec::new(),
        pending_confirmation_shown_at: None,
        pending_confirmation: None,
        selected_index: 0,
        last_query: String::new(),
        last_query_revision: QueryRevision::default(),
        last_sent_generation: 0,
        last_applied_generation: 0,
        last_cache_generation: 0,
        search_session: OverlaySearchSession::default(),
        progress_window_gate: crate::indexing_progress::ProgressWindowGate::default(),
        config_generation: 0,
        hotkey_issue_status,
        event_rx,
        is_running,
        hotkey_listener: hotkey_listener.clone(),
        event_tx: event_tx.clone(),
        hotkey_check_counter: 0,
        last_foreground_hwnd: 0,
        last_memory_log: Instant::now(),
        last_hotkey_liveness: Instant::now(),
        shared_config_generation: 0,
        housekeeping_us: Vec::with_capacity(HOUSEKEEPING_SAMPLE_WINDOW),
        // The seed read above. `quick_launch_loaded` stays false, so the real load
        // still runs and can correct this.
        quick_launch_items: seeded_quick_launch,
        quick_launch_loaded: false,
        apps_expanded: None,
        settings_open: false,
        settings_opening: false,
        #[cfg(feature = "gpui-panel")]
        native_settings: None,
        pending_show_all: None,
        bar,
        taskbar,
    };

    let worker_overlay_for_panic = overlay.clone();
    let worker_join = std::thread::Builder::new()
        .name("nex-runtime".to_string())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker.run()
            }));
            match result {
                Ok(()) => {
                    log_info("[nex] runtime worker exited cleanly");
                }
                Err(payload) => {
                    let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                        s.to_string()
                    } else if let Some(s) = payload.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "(unknown panic payload)".to_string()
                    };
                    log_warn(&format!("[nex] runtime worker PANICKED: {msg}"));
                    // Signal the overlay to stop so the host event loop
                    // exits instead of hanging forever with no events.
                    worker_overlay_for_panic.stop();
                }
            }
        });
    let worker_join = match worker_join {
        Ok(join) => join,
        Err(error) => {
            // The failed spawn drops its closure and the worker-owned sender,
            // which asks the taskbar thread to restore Explorer before exit.
            if let Some(taskbar_join) = taskbar_join {
                let _ = taskbar_join.join();
            }
            crate::overlay::bar::finish_shutdown(bar_join);
            return Err(RuntimeError::Overlay(format!(
                "failed to spawn runtime thread: {error}"
            )));
        }
    };

    // Run the WebView host event loop on the main thread (blocking).
    // tao, like winit, panics if the EventLoop is created on a
    // non-main thread. The host owns the tao window + wry WebView and
    // drives show/hide/warm-release from `UiCommand`s posted by the
    // shim. The runtime worker thread (above) drains `event_rx` and
    // calls `on_event` for each `OverlayEvent`; the host flips
    // `is_running` to `false` when its event loop exits.
    log_info("[nex] host event loop starting");
    let host_result = crate::overlay::host::run(host);
    // Logged after the loop returns, not before it starts: this line used to be
    // written just ahead of the call, so every session opened with a "shutdown"
    // line and a start read like an exit in the log.
    log_info("[nex] shutdown: host event loop returned");

    // Clear the console handler's sender so a late Ctrl+C does not
    // deliver ExternalQuit into a channel nobody reads anymore.
    crate::console_signal::clear();

    // Stop background threads that hold Arc<RwLock<CoreService>>
    // so they don't delay service drop on shutdown.
    if let Ok(guard) = service.read() {
        guard.stop_stale_pruner();
    }
    // Take the file watcher handle without holding the service read
    // lock. The consumer thread may be blocked on service.write(),
    // so we must not hold the RwLock guard while joining — deadlock.
    #[cfg(target_os = "windows")]
    let _watcher_handle = service.read().ok().and_then(|g| g.take_file_watchers());
    #[cfg(target_os = "windows")]
    let _application_watcher_handle = service
        .read()
        .ok()
        .and_then(|g| g.take_application_watchers());
    // Watcher handles are dropped here, after their service locks are released.

    // Every step below runs on the thread that owns the window, so any block
    // here is felt as the UI freezing before it exits. The elapsed times are
    // logged because a 2s stall used to fall entirely between two lines: the
    // log had one-second resolution and no per-step timing at all.
    let shutdown_started = std::time::Instant::now();
    let mut step_at = shutdown_started;
    let mut mark = |label: &str, at: &mut std::time::Instant| {
        log_info(&format!(
            "[nex] shutdown: {label} ({}ms, {}ms total)",
            at.elapsed().as_millis(),
            shutdown_started.elapsed().as_millis()
        ));
        *at = std::time::Instant::now();
    };

    // Signal the worker thread to stop immediately instead of waiting
    // for the next recv tick (removes up to 50 ms jitter on shutdown).
    log_info("[nex] shutdown: stopping worker message pump");
    overlay.stop();
    mark("worker pump stopped", &mut step_at);

    // Drop the hotkey listener (unregisters the global hotkey) and
    // wait for the worker thread to finish its `run_message_pump`.
    log_info("[nex] shutdown: dropping hotkey listener");
    drop(hotkey_listener.lock().unwrap_or_else(|e| e.into_inner()).take());
    mark("hotkey listener dropped", &mut step_at);
    log_info("[nex] shutdown: joining worker thread");
    let _ = worker_join.join();
    mark("worker thread joined", &mut step_at);
    if let Some(taskbar_join) = taskbar_join {
        log_info("[nex] shutdown: joining taskbar gate thread");
        let _ = taskbar_join.join();
        mark("taskbar gate restored", &mut step_at);
    }
    crate::overlay::bar::finish_shutdown(bar_join);
    // Commit watcher writes and wait for merges so the next launch does
    // not find a half-merged index.
    if let Ok(guard) = service.read() {
        guard.shutdown_search_index();
    }
    mark("search index shut down", &mut step_at);
    // The indexer is a child of this UI process only by convention (spawned
    // detached). Ask it to exit now so `quit` never leaves it running; its
    // parent-PID watchdog is only a backstop for crashes.
    #[cfg(target_os = "windows")]
    if std::env::var("NEX_UI_PROCESS").ok().as_deref() == Some("1") {
        if crate::ipc::indexer_is_alive(crate::ipc::INDEXER_ENDPOINT) {
            log_info("[nex] shutdown: stopping NexIndexerProcess");
            crate::ipc::shutdown_indexer(crate::ipc::INDEXER_ENDPOINT);
            mark("indexer asked to stop", &mut step_at);
        }
    }
    log_info(&format!(
        "[nex] shutdown: complete, process exiting ({}ms total)",
        shutdown_started.elapsed().as_millis()
    ));

    host_result.map_err(RuntimeError::Overlay)
}

/// Opens an http(s) URL in the default browser. Anything else is ignored.
fn open_url_in_browser(url: &str) {
    let lower = url.trim().to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return;
    }
    // A test must never open a browser tab.
    if crate::action_executor::shell_launches_suppressed() {
        return;
    }
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        );
    }
}

/// Fire a media transport command off the message-pump thread (WinRT calls
/// can block), then request a fresh now-playing push so the media view
/// updates immediately instead of waiting for the next periodic tick.
fn media_control(action: crate::media::MediaAction, overlay: &NativeOverlayShell) {
    let overlay = overlay.clone();
    std::thread::Builder::new()
        .name("nex-media-control".into())
        .spawn(move || match crate::media::control(action) {
            Ok(_) => overlay.refresh_media(),
            Err(error) => log_warn(&format!("[nex] media control failed: {error}")),
        })
        .ok();
}

/// The "Show all apps" result row is parked: the expanded view browses
/// usage-ranked apps instead, and a full-index row inside every app query
/// is noise. Flip back to `true` to restore it.
const SHOW_ALL_APPS_ENTRY: bool = false;

/// How often the hotkey listener's thread is checked for liveness. This was
/// every 32 events, which is this interval at the 250 ms tick and much faster
/// while someone is typing; a fixed interval says what it means (CIQ-257).
const HOTKEY_LIVENESS_INTERVAL: Duration = Duration::from_secs(8);

/// Housekeeping samples kept between the p50/p99 lines the perf log emits.
const HOUSEKEEPING_SAMPLE_WINDOW: usize = 128;

/// Ask the indexer to apply the recent-documents recency overlay.
///
/// The indexer owns the store and the shell-MRU scan; it enforces its own
/// interval, so a per-show request is cheap. Sending it off-thread keeps the
/// event loop free.
fn spawn_recent_documents_refresh(_service: &Arc<RwLock<CoreService>>) {
    crate::ipc::send_indexer_command("recent_documents", serde_json::Value::Null);
}

struct DesktopHost<'a> {
    route: crate::overlay::shell_surface::recovery::Access,
    overlay: &'a NativeOverlayShell,
    settings_opening: bool,
    worker: &'a mut Option<std::sync::mpsc::Sender<crate::overlay::taskbar::TaskbarGateConfig>>,
}

impl crate::overlay::shell_surface::DockHost for DesktopHost<'_> {
    fn configure_recovery(&self, on: bool) -> bool {
        self.overlay.configure_dock_recovery(on)
    }
    fn show(&self, on: bool) -> bool {
        self.overlay.set_dock_mode(on)
    }
    fn fullscreen(&self) -> bool {
        crate::window_list::foreground_is_fullscreen()
    }
    fn launcher_open(&self) -> bool {
        self.overlay.is_visible()
    }
    fn settings_opening(&self) -> bool {
        self.settings_opening
    }
    fn near_edge(&self, revealed: bool) -> bool {
        #[cfg(feature = "gpui-panel")]
        if crate::overlay::hotkey::dock_reveal_requested() {
            return true;
        }
        pointer_near_dock(crate::overlay::host::dock_hwnd(), revealed)
    }
    fn recovery_fresh(&self) -> bool {
        crate::overlay::host::dock_recovery_fresh()
    }
    fn native_owner(&self, now: Instant) -> crate::overlay::shell_surface::recovery::Access {
        self.overlay.native_dock_replacement_health(now)
    }
    fn native_painted(&self) -> bool {
        crate::overlay::host::native_dock_replacement_painted()
    }
    fn escape_route(&self) -> crate::overlay::shell_surface::recovery::Access {
        self.route
    }
    fn send_lease(&mut self, enabled: bool) -> bool {
        let request = crate::overlay::taskbar::TaskbarGateConfig { enabled };
        if self
            .worker
            .as_ref()
            .is_some_and(|tx| tx.send(request).is_ok())
        {
            return true;
        }
        *self.worker = None;
        false
    }
}

/// All mutable state owned by the runtime worker thread. The
/// `on_event` method is the body of the legacy Win32 message-pump
/// callback, refactored from a closure into a method on a struct
/// so it can be called from the worker thread.
struct RuntimeWorker {
    overlay: NativeOverlayShell,
    service: Arc<RwLock<CoreService>>,
    runtime_config: Config,
    shared_config: Arc<RwLock<Config>>,
    shared_plugin_registry: Arc<RwLock<PluginRegistry>>,
    /// Monotonically increasing counter bumped on each config reload so
    /// subsystems (search worker, overlay, action executor) can detect
    /// that they should invalidate cached state derived from the old config.
    config_generation: u64,
    background_index_refresh: BackgroundIndexRefresh,
    plugin_registry: PluginRegistry,
    search_worker: SearchWorker,
    overlay_state: OverlayState,
    max_results: usize,
    config_watcher: RuntimeConfigWatcher,
    current_results: Vec<crate::model::SearchItem>,
    current_rows: Vec<crate::overlay::OverlayRow>,
    // Carried through derived views and asynchronous favicon/expansion refreshes.
    current_rows_source: QueryRevision,
    library: all_apps::Library,
    /// The tray visibility last sent, so a config reload or the bar appearing is
    /// noticed once instead of on every tick.
    last_tray_visible: Option<bool>,
    dock: crate::overlay::shell_surface::DockSession,
    dock_status: &'static str,
    last_dock_scan: Option<std::time::Instant>,
    dock_inventory: Option<dock_inventory::Inventory<Vec<crate::dock_snapshot::DockGroup>>>,
    shell_mode: crate::overlay::shell_surface::ShellMode,
    /// Last typed publication. Unchanged scans never encode a WebView message.
    dock_snapshot: Option<Arc<crate::dock_snapshot::DockSnapshot>>,
    /// The same icon cache the overlay uses, so a dock icon is one decode.
    icon_cache: std::sync::Arc<crate::overlay::icons::IconCache>,
    /// The tray thread owns its message window for the entire lifetime.
    tray: TrayPump,
    /// The version an update check found, when it found one.
    ///
    /// Held here rather than read back out of the overlay's snapshot: the strip is
    /// pushed from this worker, and a second read of the same fact is a second answer
    /// waiting to disagree.
    bar_update: Option<String>,
    suppressed_uninstall_titles: Vec<String>,
    /// When the uninstall confirmation view was put up, for the latency line.
    pending_confirmation_shown_at: Option<std::time::Instant>,
    pending_confirmation: Option<PendingConfirmation>,
    selected_index: usize,
    last_query: String,
    last_query_revision: QueryRevision,
    last_sent_generation: u64,
    /// Generation of the last result actually applied to the overlay.
    /// Guards against an older empty result clearing a newer non-empty
    /// list while keystrokes are still in flight.
    last_applied_generation: u64,
    /// Last cache generation observed by the event loop. When it moves, the
    /// visible query is re-run so results do not wait for another keystroke.
    last_cache_generation: u64,
    search_session: OverlaySearchSession,
    progress_window_gate: crate::indexing_progress::ProgressWindowGate,
    hotkey_issue_status: Option<String>,
    event_rx: crossbeam_channel::Receiver<OverlayEvent>,
    is_running: Arc<AtomicBool>,
    hotkey_listener: Arc<Mutex<Option<HotkeyListener>>>,
    event_tx: crossbeam_channel::Sender<OverlayEvent>,
    hotkey_check_counter: u32,
    /// Last foreground window seen, so the helper's game-mode verdict is only
    /// recomputed when focus actually moves.
    last_foreground_hwnd: isize,
    last_memory_log: Instant,
    /// Last time the hotkey listener's liveness was checked.
    last_hotkey_liveness: Instant,
    /// `config_generation` as last pushed into `shared_config` and
    /// `shared_plugin_registry`. Equal generations mean the search worker
    /// already has this config, so the clones and write locks are skipped.
    shared_config_generation: u64,
    /// Durations of recent housekeeping passes (microseconds), reported as
    /// p50/p99 every `HOUSEKEEPING_SAMPLE_WINDOW` passes.
    housekeeping_us: Vec<u32>,
    /// Quick Launch items for idle state display.
    quick_launch_items: Vec<crate::overlay::model::QuickLaunchItem>,
    /// Whether Quick Launch items have been loaded for current session.
    quick_launch_loaded: bool,
    /// Query for which the "Show all apps" expansion is active. When set,
    /// the entry is suppressed in rebuilt rows until the query changes.
    apps_expanded: Option<String>,
    /// Full expanded app list waiting to be pushed after the first page
    /// has painted (see `expand_all_apps`).
    pending_show_all: Option<(QueryRevision, Vec<crate::model::SearchItem>)>,
    /// Set while the settings window is open — hotkey toggles are ignored.
    settings_open: bool,
    settings_opening: bool,
    #[cfg(feature = "gpui-panel")]
    native_settings: Option<crate::overlay::gpui_host::settings::Session>,
    /// The bar's channel. A settings save sends here rather than stopping and
    /// starting the thread, so turning the bar off hands the edge back at once.
    bar: std::sync::mpsc::Sender<crate::overlay::bar::BarConfig>,
    /// Owns Explorer taskbar calls outside the UI event loop.
    taskbar: Option<std::sync::mpsc::Sender<crate::overlay::taskbar::TaskbarGateConfig>>,
}

/// Pins whose target is gone are not rendered.
///
/// The pin itself stays in `config.toml`: it is user intent, and a path on a
/// removable drive or a network share comes back when that volume does. What
/// must not happen is showing a pin that launches nothing - the click would
/// report neither success nor failure. Reported once per path per process, so
/// the log says which entries are dead without repeating itself on every show.
/// Reveal the dock when the pointer is this close to the bottom edge.
const DOCK_REVEAL_DIP: i32 = 8;
/// Once revealed, keep it while the pointer is in the dock or the window list
/// above it. The dock is 60 tall and a short list is another 60; 120 covers
/// both without keeping the dock for most of the screen.
const DOCK_KEEP_DIP: i32 = 120;

/// Is the pointer in the dock's reveal or keep zone?
///
/// Two zones, not one: a hidden dock needs a deliberate trip to the edge, while
/// a shown one should not vanish because the pointer moved from an icon to the
/// window list above it.
fn pointer_near_dock(hwnd: isize, revealed: bool) -> bool {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetCursorPos};

    if hwnd == 0 {
        return revealed;
    }
    let hwnd = HWND(hwnd as _);
    let mut point = POINT::default();
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetCursorPos(&mut point).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
        {
            return revealed;
        }
        // A long grouped-window chooser can extend above the 120-DIP edge
        // zone. Keep either renderer open over its actual visible bounds.
        if crate::overlay::shell_surface::over_shown_dock(revealed, || {
            use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};
            if !IsWindowVisible(hwnd).as_bool() || crate::overlay::probe::cloaked(hwnd.0) != 0 {
                return None;
            }
            // Transparent menu shoulders do not extend the keep zone.
            #[cfg(feature = "gpui-panel")]
            if crate::overlay::host::outside_native_dock(hwnd.0 as isize, point.x, point.y) {
                return None;
            }
            let mut bounds = RECT::default();
            GetWindowRect(hwnd, &mut bounds).ok()?;
            Some([bounds.left, bounds.top, bounds.right, bounds.bottom])
        }, (point.x, point.y)) {
            return true;
        }
        let dip = if revealed { DOCK_KEEP_DIP } else { DOCK_REVEAL_DIP };
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let zone = (dip * dpi + 48) / 96;
        // Match the dock's actual monitor and work-area edge, not the primary
        // screen edge behind a normal Windows taskbar.
        let work = monitor.rcWork;
        work.left <= point.x && point.x < work.right
            && work.bottom - zone <= point.y && point.y < monitor.rcMonitor.bottom
    }
}

fn pins_that_still_resolve(pins: &[String]) -> Vec<String> {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};

    static REPORTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

    let mut live = Vec::with_capacity(pins.len());
    for pin in pins {
        if crate::app_target::launch_target_exists(pin) {
            live.push(pin.clone());
            continue;
        }
        let reported = REPORTED.get_or_init(|| Mutex::new(HashSet::new()));
        let Ok(mut reported) = reported.lock() else {
            continue;
        };
        if reported.insert(pin.to_ascii_lowercase()) {
            log_info(&format!(
                "[nex] quick_launch: pin '{pin}' no longer resolves; hidden (still in config)"
            ));
        }
    }
    live
}

/// One index row as a Quick Launch item.
///
/// A bookmark's title and icon live in the config and the favicon cache, not in
/// the index, so this is the one place that decides what a row looks like as an
/// item - the panel's list and the strip's pins are the same row read by the same
/// rule, rather than two mappings that agree until the first edit.
fn quick_launch_item(
    (_id, kind, title, path, subtitle, icon_path, is_pinned): (
        String,
        String,
        String,
        String,
        String,
        String,
        bool,
    ),
    config: &crate::config::Config,
) -> crate::overlay::model::QuickLaunchItem {
    let (title, icon_path) = if kind.eq_ignore_ascii_case("bookmark") {
        let title = config
            .web_bookmarks
            .iter()
            .find(|bookmark| bookmark.url.eq_ignore_ascii_case(&path))
            .map(|bookmark| bookmark.title.clone())
            .unwrap_or_else(|| crate::bookmarks::display_title(&path));
        let icon_path = crate::bookmarks::favicon_cache_path(&path)
            .to_string_lossy()
            .to_string();
        (title, icon_path)
    } else {
        (title, icon_path)
    };
    crate::overlay::model::QuickLaunchItem {
        kind,
        title,
        path,
        subtitle,
        icon_path,
        is_pinned,
    }
}

impl RuntimeWorker {
    fn push_current_rows(&self) {
        self.overlay
            .set_results(&self.current_rows, self.selected_index, self.current_rows_source);
    }

    /// Activate the "Show all apps" entry — synchronous, two-phase, and
    /// order-stable: the currently visible app rows are kept exactly as
    /// rendered (no regroup, no TopHit promotion), index apps are appended
    /// after them. Phase 1 pushes enough rows to fill the window; phase 2
    /// (`ShowAllAppsFillRest`) appends the remainder once the window is
    /// already at its capped height — no resize, no flash.
    fn expand_all_apps(&mut self) {
        const FIRST_PAGE: usize = 60;
        let query = self.overlay.query_text().trim().to_string();
        if query.is_empty() {
            return;
        }
        self.apps_expanded = Some(query);

        // Existing app rows, verbatim — positions never move.
        let mut rows: Vec<crate::overlay::OverlayRow> = self
            .current_rows
            .iter()
            .filter(|r| {
                (r.role == OverlayRowRole::Item || r.role == OverlayRowRole::TopHit)
                    && r.kind.eq_ignore_ascii_case("app")
                    && r.result_index.is_some()
            })
            .cloned()
            .collect();
        let mut results: Vec<crate::model::SearchItem> = rows
            .iter()
            .map(|r| {
                let idx = r.result_index.unwrap_or(0);
                self.current_results[idx].clone()
            })
            .collect();

        // Paths already on screen (any kind) — never duplicated.
        let mut known: std::collections::HashSet<String> = self
            .current_results
            .iter()
            .map(|r| r.path.replace('/', "\\").to_ascii_lowercase())
            .collect();

        let all_apps = {
            let guard = self.service.read().unwrap_or_else(|e| e.into_inner());
            match crate::index_store::get_all_apps(&guard.db_ref()) {
                Ok(apps) => apps,
                Err(error) => {
                    log_warn(&format!("[nex] show-all-apps index read failed: {error}"));
                    return;
                }
            }
        };

        // First page: fill up to FIRST_PAGE total rows now; queue the rest.
        let mut pending: Vec<crate::model::SearchItem> = Vec::new();
        for (id, title, path, subtitle) in all_apps {
            let key = path.replace('/', "\\").to_ascii_lowercase();
            if !known.insert(key) {
                continue;
            }
            let item = crate::model::SearchItem::new(&id, "app", &title, &path)
                .with_subtitle(&subtitle);
            if results.len() < FIRST_PAGE {
                results.push(item.clone());
                let idx = results.len() - 1;
                rows.push(result_row(&item, idx, OverlayRowRole::Item, false));
            } else {
                pending.push(item);
            }
        }

        self.current_results = results;
        self.current_rows = rows;
        self.selected_index = 0;
        self.push_current_rows();

        if !pending.is_empty() {
            self.pending_show_all = Some((self.current_rows_source, pending));
            let event_tx = self.event_tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(80));
                let _ = event_tx.send(OverlayEvent::ShowAllAppsFillRest);
            });
        }
    }

    /// Load Quick Launch items from the database and config.
    /// Called every time the overlay shows idle state to ensure fresh data.
    /// Apply a hotkey change that the live path cannot serve.
    ///
    /// The in-process detector is never torn down for a hotkey change: the
    /// hook thread, the raw-input sink and the RegisterHotKey fallback are
    /// already retargeted by
    /// [`crate::overlay::hotkey::update_live_hotkey`], and rebuilding them
    /// meant dropping a live keyboard hook, re-running the listener, and
    /// spawning console binaries — the input stall reported with every hotkey
    /// change. Only the elevated helper is regenerated here, because its
    /// `detect` flag depends on the combo, and that path closes pipes instead
    /// of killing a process.
    fn reregister_hotkey_listener(&mut self, new_hotkey: &str) {
        // Gate: only one re-registration at a time.
        if RE_REGISTERING
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            log_info("[nex] hotkey re-registration already in progress, skipping");
            return;
        }
        let new_hotkey = new_hotkey.to_string();
        std::thread::Builder::new()
            .name("nex-hotkey-reconfig".into())
            .spawn(move || {
                // Only the helper is regenerated. The listener that owns the
                // hook thread, the click-away poll and the detection event
                // channel keeps running throughout.
                crate::overlay::hotkey::restart_elevated_helper(&new_hotkey);
                RE_REGISTERING.store(false, std::sync::atomic::Ordering::SeqCst);
            })
            .ok();
    }

    fn dock_requested(&self) -> bool {
        self.shell_mode.requested(
            self.runtime_config.dock_enabled,
            self.runtime_config.taskbar_gate_enabled,
        )
    }

    fn sync_desktop(&mut self) {
        #[cfg(feature = "gpui-panel")]
        {
            use crate::overlay::refraction;
            refraction::dock::set_display_consent(self.runtime_config.dock_glass_display_capture);
            refraction::launcher::set_display_consent(self.runtime_config.launcher_glass_display_capture);
            refraction::popover::set_window_consent(self.runtime_config.appbar_glass_window_capture);
            refraction::popover::set_display_consent(self.runtime_config.appbar_glass_display_capture);
        }
        let requested = self.dock_requested();
        let plan = self.shell_mode.plan(
            requested,
            self.taskbar.is_some(),
            crate::overlay::taskbar::single_monitor,
        );
        use crate::overlay::shell_surface::DockPlan;
        #[cfg(feature = "gpui-panel")]
        let launcher_unavailable = crate::overlay::gpui_host::launcher_unavailable();
        #[cfg(not(feature = "gpui-panel"))]
        let launcher_unavailable = false;
        let plan = if launcher_unavailable {
            DockPlan::Off
        } else if plan == DockPlan::Replace
            && crate::overlay::host::native_dock_replacement_requested()
        {
            DockPlan::ReplaceNative
        } else {
            plan
        };
        let tray_visible = launcher_unavailable || self.shell_mode.keep_tray
            || requested
            || crate::overlay::tray::tray_should_show(
                self.runtime_config.bar_enabled,
                crate::overlay::bar::is_available(),
            );
        if self.last_tray_visible != Some(tray_visible) {
            self.last_tray_visible = Some(tray_visible);
            self.tray.visible(tray_visible);
        }
        let now = Instant::now();
        let mut route = self.tray.recovery(plan.recovery(), &self.runtime_config.hotkey, now);
        if !crate::overlay::probe::ui_responsive() {
            route = crate::overlay::shell_surface::recovery::Access::Lost;
        }
        let was_shown = self.dock.shown();
        let mut status = self.dock.sync(
            plan,
            self.runtime_config.dock_auto_hide,
            now,
            &mut DesktopHost {
                route,
                overlay: &self.overlay,
                settings_opening: self.settings_opening,
                worker: &mut self.taskbar,
            },
        );
        crate::overlay::host::native_dock_sync_work_area(self.dock.keep_edge());
        crate::overlay::host::set_native_dock_pinned(
            !self.runtime_config.dock_auto_hide && self.dock.keep_edge(),
        );
        if self.settings_open {
            // A sent request is not a successful handoff. Read back Explorer
            // only for an open Settings page, never in the idle hot path.
            if status == "leased" && !crate::overlay::taskbar::primary_hidden() {
                status = "pending";
            }
            if self.dock_status != status {
                self.dock_status = status;
                self.settings_feedback(crate::settings_snapshot::Feedback::DockStatus(status));
            }
        }
        if self.dock.shown() != was_shown {
            if let Some(inventory) = &mut self.dock_inventory {
                inventory.invalidate();
            }
            if !self.dock.shown()
                && let Some(previous) = self.dock_snapshot.as_deref()
                && let Some(empty) =
                    crate::dock_snapshot::DockSnapshot::changed(Some(previous), Vec::new())
            {
                // A hidden dock stops observing these windows. Force new
                // action identities when the next visible scan arrives.
                let empty = Arc::new(empty);
                self.overlay.set_dock_groups(empty.clone());
                self.dock_snapshot = Some(empty);
            }
            self.last_dock_scan = None;
        }
        if self.dock.shown()
            && self
                .last_dock_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_millis(500))
        {
            self.request_dock_scan();
        }
    }

    /// Tell the strip what changed: whether it is on, the menu's game-mode row,
    /// a waiting update, and the material.
    fn push_bar_config(&mut self) {
        let _ = self.bar.send(crate::overlay::bar::BarConfig {
            enabled: self.runtime_config.bar_enabled,
            game_mode: self.runtime_config.game_mode_enabled,
            dock_auto_hide: self.runtime_config.dock_auto_hide,
            update: self.bar_update.clone(),
            background: self.runtime_config.panel_background,
            theme: crate::overlay::platform::detect_system_theme(),
        });
    }

    fn request_dock_scan(&mut self) {
        // Lazily allocate one worker only if this run actually displays a dock.
        if self.dock_inventory.is_none() {
            let icons = self.icon_cache.clone();
            let events = self.event_tx.clone();
            #[cfg(feature = "gpui-panel")]
            let native_artwork = crate::overlay::host::native_dock_artwork_requested();
            #[cfg(feature = "gpui-panel")]
            let mut artwork = crate::dock_snapshot::DockArtwork::default();
            match dock_inventory::Inventory::spawn(
                move || {
                    let groups = crate::window_list::running(&|path| icons.data_uri_cached(path));
                    #[cfg(feature = "gpui-panel")]
                    if native_artwork {
                        let mut groups = groups;
                        artwork.capture(&mut groups, |path| icons.png_pair_cached(path));
                        return groups;
                    }
                    groups
                },
                move || events.send(OverlayEvent::DockScanReady).is_ok(),
            ) {
                Ok(worker) => self.dock_inventory = Some(worker),
                Err(error) => {
                    self.last_dock_scan = Some(Instant::now());
                    log_warn(&format!("[nex][dock] could not start inventory worker: {error}"));
                    return;
                }
            }
        }
        if self.dock_inventory.as_mut().is_some_and(|worker| worker.request()) {
            self.last_dock_scan = Some(Instant::now());
        }
    }

    fn load_quick_launch_items(&mut self) {
        let max_items = self.runtime_config.quick_launch.max_items as usize;
        let pinned = pins_that_still_resolve(&self.runtime_config.quick_launch.pinned);
        log_info(&format!("[nex] quick_launch loading pinned={:?}", pinned));
        // What the guard found, published once the guard is gone: publishing needs
        // `&mut self` (the overlay, the strip's channel, the snapshot file), and the
        // service read guard is an immutable borrow of the same `self`.
        let mut loaded = false;

        // Query the database for Quick Launch items. Use try_read so the
        // worker never blocks behind the background indexer; on contention
        // the load is retried by the tick when the lock frees up.
        if let Ok(guard) = self.service.try_read() {
            let db = guard.db_ref();
            match crate::index_store::get_quick_launch_items(&db, &pinned, max_items, self.runtime_config.quick_launch.auto_fill) {
                Ok(items) => {
                    self.quick_launch_items = items
                        .into_iter()
                        .map(|row| quick_launch_item(row, &self.runtime_config))
                        .collect();
                    self.quick_launch_loaded = true;
                    loaded = true;
                    log_info(&format!(
                        "[nex] quick_launch loaded items={}",
                        self.quick_launch_items.len()
                    ));
                }
                Err(error) => {
                    log_warn(&format!("[nex] quick_launch load failed: {error}"));
                    self.quick_launch_loaded = true;
                }
            }
        } else {
            // Indexer busy — leave quick_launch_loaded false; the tick
            // retries the load once the service lock is free.
            log_info("[nex] quick_launch load deferred (index busy)");
        }

        if loaded {
            self.overlay.set_quick_launch_items(self.quick_launch_items.clone());
            // The strip's pins are this list's pinned entries, so they land with it
            // rather than on a timer of their own.
            self.push_bar_config();
            Self::save_ql_snapshot_to(&Self::ql_snapshot_path(), &self.quick_launch_items);
        }
    }

    /// Load Quick Launch items from in-memory config (no disk read).
    /// Used after pin/unpin to avoid race with config reloader.
    fn load_quick_launch_items_from_config(&mut self) {
        if let Some(page) = self.overlay.app_library() {
            self.render_app_page(page.index);
        }
        let max_items = self.runtime_config.quick_launch.max_items as usize;
        // Use the in-memory pinned list (already updated)
        let pinned = pins_that_still_resolve(&self.runtime_config.quick_launch.pinned);

        // Query the database for Quick Launch items
        if let Ok(guard) = self.service.try_read() {
            let db = guard.db_ref();
            match crate::index_store::get_quick_launch_items(&db, &pinned, max_items, self.runtime_config.quick_launch.auto_fill) {
                Ok(items) => {
                    self.quick_launch_items = items
                        .into_iter()
                        .map(|row| quick_launch_item(row, &self.runtime_config))
                        .collect();
                    self.quick_launch_loaded = true;
                    self.overlay.set_quick_launch_items(self.quick_launch_items.clone());
                    Self::save_ql_snapshot_to(&Self::ql_snapshot_path(), &self.quick_launch_items);
                    log_info(&format!(
                        "[nex] quick_launch reloaded items={} pinned={}",
                        self.quick_launch_items.len(),
                        pinned.len()
                    ));
                }
                Err(error) => {
                    log_warn(&format!("[nex] quick_launch reload failed: {error}"));
                }
            }
        } else {
            self.quick_launch_loaded = false;
        }
    }

    /// Path of the Quick Launch snapshot (stale-while-revalidate).
    fn ql_snapshot_path() -> std::path::PathBuf {
        let base = std::env::var("APPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                let home = std::env::var("USERPROFILE")
                    .unwrap_or_else(|_| "C:\\Users\\Default".into());
                std::path::PathBuf::from(home).join("AppData").join("Roaming")
            });
        base.join("Nex").join("ql-snapshot.json")
    }

    fn save_ql_snapshot_to(path: &std::path::Path, items: &[crate::overlay::model::QuickLaunchItem]) {
        // Runs on every show and every cleared query: skip the disk write
        // when nothing changed since the last save to this path.
        static LAST_SAVED: std::sync::Mutex<Option<(std::path::PathBuf, String)>> =
            std::sync::Mutex::new(None);
        let Ok(json) = serde_json::to_string(items) else {
            return;
        };
        let mut last = LAST_SAVED.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_ref().is_some_and(|(p, j)| p == path && *j == json) {
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(path, &json).is_ok() {
            *last = Some((path.to_path_buf(), json));
        }
    }

    fn load_ql_snapshot_from(path: &std::path::Path) -> Vec<crate::overlay::model::QuickLaunchItem> {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Idle content the reveal can show at once: this session's rows, or the
    /// snapshot the last successful load wrote. Nothing here touches the
    /// database or decodes an icon, because after a long idle both of those
    /// page in from disk (337 ms measured) and the reveal must not wait.
    fn prime_idle_content(&mut self) {
        if !self.quick_launch_loaded {
            let snap = Self::load_ql_snapshot_from(&Self::ql_snapshot_path());
            if !snap.is_empty() {
                self.quick_launch_items = snap.clone();
                self.overlay.set_quick_launch_items(snap);
            }
        } else {
            self.overlay
                .set_quick_launch_items(self.quick_launch_items.clone());
        }
        // No waiting for rows: the page holds its instant idle reveal on
        // `content_pending`, and holding it is what turned a 337 ms load into a
        // blank panel. Rows land a moment later and replace this state.
        self.overlay.set_content_pending(false);
        self.show_idle_or_quick_launch();
    }

    /// Idle content for a show: fresh load, else last snapshot (instant,
    /// refreshed silently when the lock frees), else hold the reveal.
    /// Stale-while-revalidate: the snapshot keys match fresh rows, so the
    /// page skips re-animation and nothing visibly pops.
    ///
    /// Runs after the window is armed, which is why the panel no longer waits
    /// on it: `prime_idle_content` has already given the page something to
    /// reveal.
    fn prepare_idle_content(&mut self) {
        self.load_quick_launch_items();
        if !self.quick_launch_loaded {
            let snap = Self::load_ql_snapshot_from(&Self::ql_snapshot_path());
            if !snap.is_empty() {
                self.quick_launch_items = snap.clone();
                self.overlay.set_quick_launch_items(snap);
                self.overlay.set_content_pending(false);
            } else {
                self.overlay.set_content_pending(true);
            }
        } else {
            self.overlay.set_content_pending(false);
        }
        self.show_idle_or_quick_launch();
    }

    /// Shared keyboard-Escape / outside-click dismissal.
    fn dismiss_overlay(&mut self) {
        self.dismiss_overlay_with_foreground_policy(false);
    }

    fn dismiss_overlay_with_foreground_policy(&mut self, preserve_foreground: bool) {
        let before_shim = self.overlay.is_visible();
        let before_overlay = self.overlay_state.is_visible();
        let action = self.overlay_state.on_escape();
        log_info(&format!(
            "[nex::debug] Escape: before(shim={} overlay={}) on_escape={}",
            before_shim, before_overlay, action,
        ));
        if action {
            if preserve_foreground {
                self.overlay.hide_after_app_switch();
            } else {
                self.overlay.hide();
            }
            let after_shim = self.overlay.is_visible();
            let after_overlay = self.overlay_state.is_visible();
            log_info(&format!(
                "[nex::debug] Escape: after(shim={} overlay={})",
                after_shim, after_overlay,
            ));
            reset_overlay_session(
                &self.overlay,
                &mut self.current_results,
                &mut self.selected_index,
            );
            self.pending_confirmation = None;
            self.apps_expanded = None;
            self.pending_show_all = None;
            self.last_query.clear();
            self.last_sent_generation = 0;
            self.search_session.clear();
            self.search_worker.clear_session();
            while self.search_worker.try_recv().is_some() {}
        }
    }

    /// Show Quick Launch items in idle state if available.
    fn show_idle_or_quick_launch(&mut self) {
        if self.overlay.app_library().is_some() { return; }
        if self.runtime_config.view_mode.shows_idle_feed()
            && !self.quick_launch_items.is_empty()
        {
            crate::runtime_overlay_rows::set_quick_launch_overlay_state(
                &self.overlay,
                &self.quick_launch_items,
            );
        } else {
            set_idle_overlay_state(&self.overlay);
        }
        if let Some(issue) = self.hotkey_issue_status.as_deref() {
            self.overlay.set_status_text(issue);
        }
    }

    /// Report a launch/action failure to the user.
    ///
    /// The launch paths hide the panel before they start the target, so the
    /// target window can take the foreground. On failure that leaves the
    /// status line on a window nobody can see: the panel vanishes and nothing
    /// opens. Re-show it with the message instead, and put `OverlayState` back
    /// in step — the caller has already flipped it to "hidden" via
    /// `on_escape()`, so leaving it there desyncs Escape and the hotkey toggle
    /// from the window that is now on screen.
    fn report_action_failure(&mut self, message: &str) {
        report_failed_action(&self.overlay, &mut self.overlay_state, message);
    }

    /// Take the service read lock for an action path, logging the wait when
    /// it is long enough to be felt. Actions only ever need a shared view of
    /// the service, so a reader is enough; a blocking write lock here would
    /// also queue behind every other reader, including the startup store
    /// load, which is what made Enter land late after the panel had gone.
    /// A wait that remains is a writer holding the lock; record it instead
    /// of letting it read as a mystery delay.
    fn service_read_for_action(&self, what: &str) -> RwLockReadGuard<'_, CoreService> {
        let started = Instant::now();
        let guard = self.service.read().unwrap_or_else(|e| e.into_inner());
        let waited_ms = started.elapsed().as_millis();
        if waited_ms >= 50 {
            log_info(&format!("[nex] {what} lock_wait_ms={waited_ms}"));
        }
        guard
    }

    fn launch_quick_launch_item(&mut self, path: &str) {
        let Some(item) = self.quick_launch_items.iter().find(|item| item.path == path) else {
            return;
        };
        let title = item.title.clone();
        let path = item.path.clone();
        self.overlay.hide_sync();
        self.overlay_state.on_escape();
        match crate::action_executor::launch_open_target(&path) {
            Ok(()) => {
                log_info(&format!("[nex] quick_launch launched '{title}'"));
                let id = {
                    let guard = self.service_read_for_action("quick_launch lookup");
                    let db = guard.db_ref();
                    crate::index_store::find_item_by_path_or_title(&db, &path)
                        .ok()
                        .flatten()
                        .map(|(id, _, _, _, _)| id)
                };
                if let Some(id) = id {
                    let guard = self.service_read_for_action("quick_launch record");
                    if let Err(error) = guard.record_successful_launch_by_id(&id) {
                        log_warn(&format!("[nex] record_launch failed: {error}"));
                    }
                }
                reset_overlay_session(
                    &self.overlay,
                    &mut self.current_results,
                    &mut self.selected_index,
                );
                self.last_query.clear();
                self.search_session.clear();
                self.search_worker.clear_session();
            }
            Err(error) => {
                self.report_action_failure(&format!("Launch error: {error}"));
            }
        }
    }

    /// Pin an app to Quick Launch by title.
    fn pin_app_to_quick_launch(&mut self, title: &str) {
        let raw_title = title.trim();
        if raw_title.is_empty() {
            return;
        }
        // The pin icon sends the row's path/URL whenever it has one — only
        // bare titles need the index lookup. Treating a path as a title is
        // what produced "app 'shell:AppsFolder\...' not found".
        if looks_like_pin_path(raw_title) {
            self.add_to_quick_launch(raw_title);
            return;
        }
        let title = raw_title.strip_prefix("Open ").unwrap_or(raw_title).trim();
        let direct_url = crate::config::normalize_bookmark_url(raw_title).ok();
        let url_pin = self.runtime_config.quick_launch.pinned.iter()
            .find(|path| path.eq_ignore_ascii_case(title) || path.eq_ignore_ascii_case(raw_title))
            .cloned();
        // Find the app path from search results or Quick Launch items
        let app_path = self.current_results.iter()
            .find(|item| item.title.eq_ignore_ascii_case(title) && item.kind.eq_ignore_ascii_case("app"))
            .map(|item| item.path.clone())
            .or_else(|| {
                self.quick_launch_items.iter()
                    .find(|item| item.title.eq_ignore_ascii_case(title))
                    .map(|item| item.path.clone())
            });

        let url = self.current_results.iter()
            .find(|item| item.kind.eq_ignore_ascii_case("action")
                && (item.title.eq_ignore_ascii_case(raw_title)
                    || item.title.eq_ignore_ascii_case(&format!("Open {title}"))))
            .map(|item| item.path.clone())
            .filter(|path| path.starts_with("http://") || path.starts_with("https://"));
        let Some(path) = direct_url.or(app_path).or(url).or(url_pin) else {
            log_warn(&format!("[nex] quick_launch pin failed: app '{}' not found", title));
            return;
        };

        // Normalize the path for comparison
        let normalized = path.replace('/', "\\").to_ascii_lowercase();

        // Add to config pinned list if not already there
        let already_pinned = self.runtime_config.quick_launch.pinned.iter().any(|p| {
            p.replace('/', "\\").to_ascii_lowercase() == normalized
        });

        if !already_pinned {
            let pinned_value = path;
            if let Ok(normalized_url) = crate::config::normalize_bookmark_url(&pinned_value) {
                if !self.runtime_config.web_bookmarks.iter().any(|bookmark| bookmark.url == normalized_url) {
                    let title = crate::bookmarks::display_title(&normalized_url);
                    if let Ok(mut bookmark) = crate::config::WebBookmark::new(title, &normalized_url) {
                        bookmark.icon_path = crate::bookmarks::favicon_cache_path(&normalized_url)
                            .to_string_lossy().to_string();
                        self.runtime_config.web_bookmarks.push(bookmark);
                    }
                }
            }
            self.runtime_config.quick_launch.pinned.push(pinned_value);

            // Persist to config file and prevent reloader from overwriting
            if let Err(error) = self.save_config_and_prevent_reload() {
                log_warn(&format!("[nex] quick_launch pin save failed: {error}"));
            } else {
                log_info(&format!("[nex] quick_launch pinned '{}'", title));
                log_info(&format!("[nex] quick_launch pinned_list={:?}", self.runtime_config.quick_launch.pinned));
                // Reload Quick Launch items from in-memory config FIRST
                self.load_quick_launch_items_from_config();
                // If in Quick Launch mode (empty query), rebuild the rows
                if self.overlay.query_text().trim().is_empty() {
                    self.show_idle_or_quick_launch();
                } else {
                    // In search mode — just push state (includes updated quickLaunch array for pin icons)
                    self.overlay.set_status_text_and_refresh(&format!("Pinned '{}' to Quick Launch", title));
                }
            }
        }
    }

    /// Unpin an app from Quick Launch by title.
    fn unpin_app_from_quick_launch(&mut self, title: &str) {
        let title = title.trim();
        if title.is_empty() {
            return;
        }

        // Settings and Control Panel entries are launch protocols, not
        // indexed apps. Remove stale UI/config state directly by URI.
        if title.starts_with("ms-settings:") || title.eq_ignore_ascii_case("sysdm.cpl") {
            let normalized = title.replace('/', "\\").to_ascii_lowercase();
            self.runtime_config.quick_launch.pinned.retain(|p| {
                p.replace('/', "\\").to_ascii_lowercase() != normalized
            });
            self.quick_launch_items.retain(|item| {
                item.path.replace('/', "\\").to_ascii_lowercase() != normalized
                    && !(item.title.eq_ignore_ascii_case(title) && item.is_pinned)
            });
            let _ = self.save_config_and_prevent_reload();
            self.load_quick_launch_items_from_config();
            if self.overlay.query_text().trim().is_empty() {
                self.show_idle_or_quick_launch();
            } else {
                self.overlay.set_status_text_and_refresh(&format!("Unpinned '{}' from Quick Launch", title));
            }
            log_info(&format!("[nex] quick_launch unpinned '{title}'"));
            return;
        }

        if let Ok(url) = crate::config::normalize_bookmark_url(title) {
            let before = self.runtime_config.quick_launch.pinned.len();
            self.runtime_config.quick_launch.pinned.retain(|p| {
                !crate::config::normalize_bookmark_url(p)
                    .map(|candidate| candidate.eq_ignore_ascii_case(&url))
                    .unwrap_or(false)
            });
            self.runtime_config.web_bookmarks.retain(|bookmark| !bookmark.url.eq_ignore_ascii_case(&url));
            if self.runtime_config.quick_launch.pinned.len() != before {
                let _ = self.save_config_and_prevent_reload();
                self.load_quick_launch_items_from_config();
                self.show_idle_or_quick_launch();
            }
            return;
        }

        // Config is source of truth. This also removes stale pins whose item
        // disappeared from the index, such as old Settings protocol entries.
        let from_config = self.runtime_config.quick_launch.pinned.iter()
            .find(|p| {
                p.eq_ignore_ascii_case(title)
                    || p.replace('/', "\\").eq_ignore_ascii_case(&title.replace('/', "\\"))
            })
            .cloned();

        // First, try to find by title in quick_launch_items (idle state).
        let app_path = from_config.or_else(|| self.quick_launch_items.iter()
            .find(|item| item.title.eq_ignore_ascii_case(title) && item.is_pinned)
            .map(|item| item.path.clone()));

        // If not found, try to find by title in current_results (search mode).
        let path_to_remove = if let Some(path) = app_path {
            path
        } else {
            {
                let from_quick_launch = self.quick_launch_items.iter()
                    .find(|item| item.title.eq_ignore_ascii_case(title) && item.is_pinned)
                    .map(|item| item.path.clone());
                if let Some(path) = from_quick_launch {
                    path
                } else {
                let from_results = self.current_results.iter()
                    .find(|item| item.title.eq_ignore_ascii_case(title))
                    .map(|item| item.path.clone());
                match from_results {
                    Some(path) => path,
                    None => {
                        log_warn(&format!("[nex] quick_launch unpin failed: app '{}' not found in results", title));
                        return;
                    }
                }
                }
            }
        };

        // Normalize the path for comparison
        let normalized = path_to_remove.replace('/', "\\").to_ascii_lowercase();

        // Remove from config pinned list
        self.runtime_config.quick_launch.pinned.retain(|p| {
            p.replace('/', "\\").to_ascii_lowercase() != normalized
        });

        // Persist to config file and prevent reloader from overwriting
        if let Err(error) = self.save_config_and_prevent_reload() {
            log_warn(&format!("[nex] quick_launch unpin save failed: {error}"));
        } else {
            log_info(&format!("[nex] quick_launch unpinned '{}'", title));
            log_info(&format!("[nex] quick_launch pinned_list={:?}", self.runtime_config.quick_launch.pinned));
            // Reload Quick Launch items from in-memory config FIRST
            self.load_quick_launch_items_from_config();
            // If in Quick Launch mode (empty query), rebuild the rows
            if self.overlay.query_text().trim().is_empty() {
                self.show_idle_or_quick_launch();
            } else {
                // In search mode — just push state (includes updated quickLaunch array for pin icons)
                self.overlay.set_status_text_and_refresh(&format!("Unpinned '{}' from Quick Launch", title));
            }
        }
    }

    /// Save config and update watcher timestamp to prevent reloader from overwriting.
    fn save_config_and_prevent_reload(&mut self) -> Result<(), String> {
        crate::config::save(&self.runtime_config)
            .map_err(|e| format!("save failed: {e}"))?;
        self.note_config_saved();
        Ok(())
    }

    fn note_config_saved(&mut self) {
        // An in-process save is a config change like any other: it has to move
        // the generation so the search worker's shared copy is refreshed on the
        // next housekeeping pass, and so results derived from the old config
        // are dropped. This is what the old unconditional shared-config write in
        // the event preamble used to cover (CIQ-257).
        self.config_generation = self.config_generation.wrapping_add(1);
        self.last_sent_generation = 0;
        // Update the watcher's last_modified to the current file time
        // so the config reloader doesn't see it as "changed" and overwrite our in-memory state.
        if let Some(modified) = crate::runtime_index::config_file_modified_time(&self.runtime_config.config_path) {
            self.config_watcher.last_modified = Some(modified);
        }
    }

    fn fetch_current_website_favicons(&self) {
        let urls: std::collections::HashSet<String> = self
            .current_results
            .iter()
            .filter(|item| item.id.starts_with(crate::action_registry::ACTION_OPEN_URL_PREFIX))
            .map(|item| item.path.clone())
            .filter(|url| !crate::bookmarks::favicon_cache_path(url).is_file())
            .collect();

        for url in urls {
            let event_tx = self.event_tx.clone();
            std::thread::Builder::new()
                .name("nex-website-favicon".into())
                .spawn(move || {
                    if let Ok(path) = crate::bookmarks::download_favicon(&url) {
                        let _ = event_tx.send(OverlayEvent::BookmarkIconReady(
                            url,
                            path.to_string_lossy().to_string(),
                        ));
                    }
                })
                .ok();
        }
    }

    fn bookmark_url(&mut self, title: &str, url: &str, remove: bool) {
        let Ok(normalized_url) = crate::config::normalize_bookmark_url(url) else {
            self.overlay.set_status_text("Invalid bookmark URL");
            return;
        };
        if remove {
            self.runtime_config
                .web_bookmarks
                .retain(|bookmark| !bookmark.url.eq_ignore_ascii_case(&normalized_url));
        } else if !self
            .runtime_config
            .web_bookmarks
            .iter()
            .any(|bookmark| bookmark.url.eq_ignore_ascii_case(&normalized_url))
        {
            match crate::config::WebBookmark::new(title, &normalized_url) {
                Ok(bookmark) => self.runtime_config.web_bookmarks.push(bookmark),
                Err(error) => {
                    self.overlay.set_status_text(&error);
                    return;
                }
            }
        }
        if let Err(error) = self.save_config_and_prevent_reload() {
            self.overlay.set_status_text(&format!("Bookmark save failed: {error}"));
        } else {
            self.overlay.set_status_text(if remove {
                "Bookmark removed"
            } else {
                "Bookmark saved"
            });
            if !remove {
                let url = normalized_url.clone();
                let event_tx = self.event_tx.clone();
                std::thread::Builder::new()
                    .name("nex-bookmark-favicon".into())
                    .spawn(move || {
                        if let Ok(path) = crate::bookmarks::download_favicon(&url) {
                            let _ = event_tx.send(OverlayEvent::BookmarkIconReady(
                                url,
                                path.to_string_lossy().to_string(),
                            ));
                        }
                    })
                    .ok();
            }
        }
    }

    /// Add an app to Quick Launch by path (from search results).
    fn add_to_quick_launch(&mut self, path: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }

        // Normalize the path for comparison
        let normalized = trimmed.replace('/', "\\").to_ascii_lowercase();

        // Add to config pinned list if not already there
        let already_pinned = self.runtime_config.quick_launch.pinned.iter().any(|p| {
            p.replace('/', "\\").to_ascii_lowercase() == normalized
        });

        if !already_pinned {
            self.runtime_config.quick_launch.pinned.push(trimmed.to_string());

            // Persist to config file and prevent reloader from overwriting
            if let Err(error) = self.save_config_and_prevent_reload() {
                log_warn(&format!("[nex] quick_launch add save failed: {error}"));
            } else {
                log_info(&format!("[nex] quick_launch added '{}'", trimmed));
                log_info(&format!("[nex] quick_launch pinned_list={:?}", self.runtime_config.quick_launch.pinned));
                // Reload Quick Launch items from in-memory config FIRST
                self.load_quick_launch_items_from_config();
                // If in Quick Launch mode (empty query), rebuild the rows
                if self.overlay.query_text().trim().is_empty() {
                    self.show_idle_or_quick_launch();
                } else {
                    // In search mode — just push state (includes updated quickLaunch array for pin icons)
                    self.overlay.set_status_text_and_refresh(&format!("Added to Quick Launch"));
                }
            }
        } else {
            log_info(&format!("[nex] quick_launch already pinned '{}'", trimmed));
        }
    }

    fn run(self) {
        // Share `self` with the closure via `Rc<RefCell<>>`. The
        // worker thread is single-threaded, so `RefCell::borrow_mut`
        // never panics from contention (only from aliasing, which
        // the closure doesn't do).
        let shared: Rc<RefCell<Self>> = Rc::new(RefCell::new(self));
        let shared_for_closure = shared.clone();
        let (overlay, event_rx, is_running) = {
            let guard = shared.borrow();
            (
                guard.overlay.clone(),
                guard.event_rx.clone(),
                guard.is_running.clone(),
            )
        };
        let _ = overlay.run_message_pump(&event_rx, &is_running, move |event| {
            let _ = shared_for_closure.borrow_mut().on_event(event);
        });
    }

    fn handle_context_action(&mut self, action: &str, _title: &str, path: &str) {
        match action {
            "runas" => {
                let target = if !path.is_empty() { path } else { _title };
                self.overlay.hide_sync();
                self.overlay_state.on_escape();
                match crate::action_executor::launch_as_admin(target) {
                    Ok(()) => {
                        log_info(&format!("[nex] launched as admin: '{target}'"));
                        reset_overlay_session(
                            &self.overlay,
                            &mut self.current_results,
                            &mut self.selected_index,
                        );
                        self.last_query.clear();
                        self.search_session.clear();
                        self.search_worker.clear_session();
                    }
                    Err(error) => {
                        self.report_action_failure(&format!("Run as admin error: {error}"));
                    }
                }
            }
            "openfolder" => {
                if path.is_empty() { return; }
                // Resolve shell:AppsFolder known-folder URIs to their real
                // file first; what survives must be a filesystem path —
                // ms-settings:/.cpl/UWP AUMIDs have no containing folder,
                // so silently ignore instead of opening a wrong directory.
                let target = crate::action_executor::resolve_shell_appsfolder_path(&path)
                    .unwrap_or_else(|| path.to_string());
                if crate::action_executor::is_non_filesystem_open_target(&target) {
                    return;
                }
                self.overlay.hide_sync();
                self.overlay_state.on_escape();
                match crate::action_executor::open_file_location(&target) {
                    Ok(()) => {
                        log_info(&format!( "[nex] opened file location: '{}'", target));
                        reset_overlay_session(
                            &self.overlay,
                            &mut self.current_results,
                            &mut self.selected_index,
                        );
                        self.last_query.clear();
                        self.search_session.clear();
                        self.search_worker.clear_session();
                    }
                    Err(error) => {
                        self.report_action_failure(&format!("Open location error: {error}"));
                    }
                }
            }
            "copypath" => {
                if path.is_empty() { return; }
                if copy_to_clipboard(path) {
                    self.overlay.set_status_text("Path copied to clipboard");
                } else {
                    self.overlay.set_status_text("Failed to copy path");
                }
            }
            // Opening a file from a transcript card. The card shows the path it
            // will open, and the user clicked it, so it runs without a prompt.
            "openpath" => {
                if path.is_empty() { return; }
                if let Err(error) = crate::action_executor::launch_path(path) {
                    self.overlay.set_status_text(&format!("Open error: {error}"));
                }
            }
            "pin" => {
                if !path.is_empty() { self.add_to_quick_launch(path); }
                else { self.pin_app_to_quick_launch(_title); }
            }
            "unpin" => {
                self.unpin_app_from_quick_launch(_title);
            }
            _ => {
                log_warn(&format!("[nex] unknown context action: {action}"));
            }
        }
    }

    /// Record one housekeeping pass and report p50/p99 every
    /// `HOUSEKEEPING_SAMPLE_WINDOW` of them.
    ///
    /// The audit that filed CIQ-257 could only say the preamble's cost "needs
    /// measurement". One line per ~32 s of ticks turns that into a number in
    /// `nex.log`, so a regression here is visible without a profiler.
    fn record_housekeeping(&mut self, elapsed: Duration) {
        let micros = elapsed.as_micros().min(u32::MAX as u128) as u32;
        self.housekeeping_us.push(micros);
        if self.housekeeping_us.len() < HOUSEKEEPING_SAMPLE_WINDOW {
            return;
        }
        let mut sorted = self.housekeeping_us.clone();
        sorted.sort_unstable();
        log_info(&format!(
            "[nex::perf] housekeeping n={} p50_us={} p99_us={} max_us={}",
            sorted.len(),
            percentile_us(&sorted, 50),
            percentile_us(&sorted, 99),
            sorted[sorted.len() - 1],
        ));
        self.housekeeping_us.clear();
    }

    /// The work a tick does, whoever it is that woke the worker: the config
    /// poll, the shared-config sync, the index-refresh apply, the
    /// cache-generation requery, the listener liveness check and the Quick
    /// Launch retry.
    ///
    /// This used to run in front of *every* event, so the typing path and the
    /// hidden 250 ms tick each paid two `Config` clones, a deep compare and a
    /// write-locked sync of `shared_config`/`shared_plugin_registry` for a
    /// change that had not happened. Measured on the owner's config: ~23 us
    /// per event of that work, with the search worker reading both locks once
    /// per search batch. It now runs when something can actually have changed;
    /// see `wants_housekeeping`.
    fn housekeeping(&mut self) {
        let started = Instant::now();

        if self.last_memory_log.elapsed() >= Duration::from_secs(30) {
            if let Ok(guard) = self.service.try_read() {
                guard.log_memory_stats();
            }
            self.last_memory_log = Instant::now();
        }

        if self.last_hotkey_liveness.elapsed() >= HOTKEY_LIVENESS_INTERVAL
            && !RE_REGISTERING.load(std::sync::atomic::Ordering::SeqCst)
            && !QUIT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst)
        {
            self.last_hotkey_liveness = Instant::now();
            let needs_restart = match self.hotkey_listener.lock() {
                Ok(guard) => match guard.as_ref() {
                    Some(listener) => !listener.is_alive(),
                    None => false,
                },
                Err(_) => false,
            };
            if needs_restart {
                log_warn("[nex] hotkey listener thread died; attempting restart");
                // Taken here and released on the recover thread: a listener's
                // Drop stops its helper and posts WM_QUIT, both of which must
                // stay off the runtime worker.
                let dead_listener = self
                    .hotkey_listener
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take());
                // Recovery runs on its own thread so the worker never blocks —
                // same pattern as config-change re-registration.
                let recovery_hotkey = self.runtime_config.hotkey.clone();
                let recovery_etx = self.event_tx.clone();
                let recovery_lh = self.hotkey_listener.clone();
                std::thread::Builder::new()
                    .name("nex-hotkey-recover".into())
                    .spawn(move || {
                        drop(dead_listener);
                        if QUIT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
                            log_info("[nex] skipping hotkey listener restart: quit in progress");
                            return;
                        }
                        match HotkeyListener::start_no_helper(&recovery_hotkey, recovery_etx) {
                            Ok(listener) => {
                                log_info("[nex] hotkey listener restarted successfully");
                                if let Ok(mut guard) = recovery_lh.lock() {
                                    *guard = Some(listener);
                                }
                                // The new listener owns detection; regenerate
                                // the helper separately so it never gates the
                                // restart, and no console binary is spawned on
                                // the way.
                                crate::overlay::hotkey::restart_elevated_helper(&recovery_hotkey);
                                crate::overlay::host::rearm_raw_input_sink();
                            }
                            Err(error) => {
                                log_warn(&format!(
                                    "[nex] hotkey listener restart failed: {error}"
                                ));
                            }
                        }
                    })
                    .ok();
            }
        }

        // The message-pump callback must never block on the service
        // lock. The service is shared with the background indexer
        // thread and the per-root directory-watcher consumer threads,
        // and any blocking wait here would prevent the message pump
        // from delivering WM_HOTKEY and other input. We use `try_lock`
        // and skip the tick if a worker is currently holding the
        // service; the work is re-attempted on the next event.
        let was_indexing_complete = self
            .background_index_refresh
            .completed
            .load(std::sync::atomic::Ordering::Acquire);
        // Set when a hotkey change needs the full re-registration path but
        // the service lock is held — applied after the block above drops it.
        let mut needs_reregister: Option<String> = None;

        let mut refresh_bar = false;
        if let Ok(svc) = self.service.try_write() {
            let reload = maybe_apply_runtime_config_reload(
                &self.overlay,
                &*svc,
                &self.service,
                &mut self.runtime_config,
                &mut self.plugin_registry,
                &mut self.search_session,
                &mut self.pending_confirmation,
                &mut self.max_results,
                &mut self.config_watcher,
                &mut self.background_index_refresh,
            );
            if reload.hotkey_changed {
                log_info(&format!(
                    "[nex] config hotkey changed, applying live for '{}'",
                    self.runtime_config.hotkey,
                ));
                // The in-process detector is only ever retargeted, never
                // rebuilt: dropping it pushed the whole re-registration
                // (console spawns, a fresh hook thread) onto the critical
                // path, which froze input after every hotkey change.
                if crate::overlay::hotkey::update_live_hotkey(&self.runtime_config.hotkey) {
                    log_info("[nex] hotkey updated live (helper reloaded config)");
                } else {
                    // Deferred: `svc` holds an immutable borrow of self for
                    // the rest of this block; regenerate the helper after it
                    // drops.
                    needs_reregister = Some(self.runtime_config.hotkey.clone());
                }
                // Status text already set by maybe_apply_runtime_config_reload.
            }
            if reload.values_changed {
                refresh_bar = true;
                // A reload that changed a value invalidates every search
                // derived from the old config. The reload itself has already
                // dropped the session; the generation is what makes the sync
                // below push the new config to the search worker.
                self.config_generation = self.config_generation.wrapping_add(1);
                self.search_worker.clear_session();
                self.last_sent_generation = 0;
            }
            // Heavy index apply is deferred to a background thread by
            // maybe_apply_background_index_refresh; do not run it while
            // holding the service write lock here.
        } else {
            // Service lock is held by a worker. The config reloader,
            // index-refresh applicator, and watcher starter will
            // retry on the next event; the cost of skipping a tick
            // is bounded by the worker's per-item critical section.
        }

        if refresh_bar {
            // The config watcher also handles edits made outside Settings.
            self.push_bar_config();
        }

        // Keep the search worker's config in sync — but only when something
        // actually changed it. `save_config_and_prevent_reload` and the config
        // poller both move `config_generation`, so this is one generation
        // compare per pass instead of two `Config` clones per event. The write
        // lock is only taken when the search worker would otherwise serve
        // stale results (show_files/show_folders/dsl/plugin toggles).
        if self.shared_config_generation != self.config_generation {
            self.shared_config_generation = self.config_generation;
            if let Ok(mut cfg) = self.shared_config.write() {
                *cfg = self.runtime_config.clone();
            }
            if let Ok(mut reg) = self.shared_plugin_registry.write() {
                *reg = self.plugin_registry.clone();
            }
        }

        maybe_apply_background_index_refresh(
            &self.service,
            &mut self.background_index_refresh,
            &self.runtime_config,
        );
        // No in-process watcher start lives here. Discovery, pruners and file
        // and app watchers belong to NexIndexerProcess, which starts them for
        // itself; the UI only ever searches the snapshot it publishes. The
        // single-process branch that used to sit here was unreachable anyway
        // (this binary sets NEX_UI_PROCESS=1 before the loop runs), and had it
        // ever run it would have broken that boundary.

        // Deferred helper regeneration (svc borrow dropped above). The
        // in-process detector stays exactly as it is.
        if let Some(new_hotkey) = needs_reregister.take() {
            log_info(&format!(
                "[nex] regenerating the elevated helper for '{new_hotkey}'"
            ));
            self.reregister_hotkey_listener(&new_hotkey);
        }

        if !was_indexing_complete
            && self
                .background_index_refresh
                .completed
                .load(std::sync::atomic::Ordering::Acquire)
            && !self.last_query.is_empty()
        {
            let pending_query = self.last_query.clone();
            self.last_query.clear();
            apply_query_change(
                pending_query,
                &self.overlay,
                &self.search_worker,
                &self.runtime_config,
                self.config_generation,
                self.max_results,
                &mut self.pending_confirmation,
                &mut self.current_results,
                &mut self.selected_index,
                &mut self.last_query,
                &mut self.last_query_revision,
                &mut self.last_sent_generation,
            );
        }

        // The indexer can add or remove items while the overlay is open. Re-run
        // the visible query so the rows match the new set; a hidden overlay only
        // drops its caches. Bursts coalesce inside the search worker.
        let cache_generation = self
            .service
            .try_read()
            .map(|svc| svc.search_generation())
            .unwrap_or(self.last_cache_generation);
        if cache_generation != self.last_cache_generation {
            self.last_cache_generation = cache_generation;
            self.search_session.clear();
            self.search_worker.clear_session();
            if self.overlay.app_library().is_some() {
                self.request_app_library();
            } else if self.overlay.is_visible() {
                let active_query = self.overlay.query_text();
                if !active_query.trim().is_empty() {
                    log_info(&format!(
                        "[nex] requery_on_cache_change generation={cache_generation} query_len={}",
                        active_query.trim().len()
                    ));
                    // A new cache snapshot is an explicit retry even when the
                    // same edit previously kept its rows after a busy error.
                    self.last_query.clear();
                    apply_query_change(
                        active_query,
                        &self.overlay,
                        &self.search_worker,
                        &self.runtime_config,
                        self.config_generation,
                        self.max_results,
                        &mut self.pending_confirmation,
                        &mut self.current_results,
                        &mut self.selected_index,
                        &mut self.last_query,
                        &mut self.last_query_revision,
                        &mut self.last_sent_generation,
                    );
                }
            } else {
                self.current_results.clear();
                self.selected_index = 0;
            }
        }

        // Retry a quick-launch load deferred by a busy indexer. The show
        // path opens the overlay immediately even when the service lock is
        // contended, so fill the idle view as soon as the lock frees.
        if !self.quick_launch_loaded && self.overlay.is_visible() {
            self.load_quick_launch_items();
            if self.quick_launch_loaded && self.overlay.query_text().trim().is_empty() {
                self.overlay.set_content_pending(false);
                self.show_idle_or_quick_launch();
            }
        }
        self.record_housekeeping(started.elapsed());
    }

    fn finish_settings_close(&mut self) {
        #[cfg(feature = "gpui-panel")]
        { self.native_settings = None; }
        self.settings_open = false;
        if std::mem::take(&mut self.settings_opening)
            && crate::overlay::host::native_dock_replacement_requested()
        {
            self.sync_desktop();
        }
        log_info("[nex] settings closed — hotkey re-enabled");
    }

    fn settings_feedback(&self, feedback: crate::settings_snapshot::Feedback) {
        #[cfg(feature = "gpui-panel")]
        if let Some(session) = &self.native_settings {
            session.reply(feedback);
        }
    }

    fn on_event(&mut self, event: OverlayEvent) {
        let received_at = Instant::now();
        // Resolve a menu intent on the owning worker. Never use the current
        // hover selection or a path provided by a renderer for this action.
        let event = if let OverlayEvent::ResultAction(request) = event {
            let Some(event) = self.overlay.resolve_result_action(request) else { return };
            event
        } else { event };
        self.hotkey_check_counter = self.hotkey_check_counter.wrapping_add(1);

        // Keep the helper's game-mode verdict current. It has to be pushed
        // before a press, and the helper owns Win detection, so nex cannot
        // decide at press time.
        crate::runtime_hotkey::refresh_helper_game_mode(
            &self.runtime_config,
            &mut self.last_foreground_hwnd,
        );

        // Diagnostic: heartbeat every 128 events (Tick or otherwise)
        if self.hotkey_check_counter % 128 == 0 {
            log_info(&format!(
                "[nex::diag] worker alive counter={} event={:?}",
                self.hotkey_check_counter,
                event,
            ));
        }

        // Housekeeping is fixed cost, not per-event cost: the config poll
        // and its clones, the shared-config sync, the index-refresh apply, the
        // cache-generation requery and the Quick Launch retry run on the 250 ms
        // tick and after config-changing events only (CIQ-257).
        if wants_housekeeping(&event) {
            self.housekeeping();
        }

        match event {
            OverlayEvent::Hotkey { enqueued_at, entry, .. } => {
                if self.settings_open {
                    return; // Settings owns the moment — don't summon the launcher over it
                }
                // Duplicate detections of one press are dropped at the
                // source (`hotkey::send_hotkey_event`). Do NOT reintroduce
                // a debounce here: on receipt the two copies can arrive
                // seconds apart (busy worker), so both pass and one press
                // toggles twice — the first-seconds-after-launch bug.
                log_info(&format!(
                    "[nex] hotkey_event received input_queue_ms={}",
                    received_at.saturating_duration_since(enqueued_at).as_millis(),
                ));
                let overlay_visible = self.overlay.is_visible();
                let state_before = self.overlay_state.is_visible();
                self.overlay_state.set_visible(overlay_visible);
                let state_after = self.overlay_state.is_visible();
                log_info(&format!(
                    "[nex::debug] Hotkey: shim_visible={} overlay_state_before={} overlay_state_after={}",
                    overlay_visible, state_before, state_after,
                ));
                if self.overlay.app_library().is_none() && self.overlay.query_text().trim().starts_with('=') {
                    let query = self.overlay.query_text();
                    if let Some(expr) = query.trim().strip_prefix('=') {
                        let expr = expr.trim();
                        if let Ok(value) = crate::calculator::evaluate(expr) {
                            let display = format_result(value);
                            let status_text = if copy_to_clipboard(&display) {
                                format!("Copied: {display}")
                            } else {
                                format!("= {display}")
                            };
                            self.overlay.set_status_text(&status_text);
                        }
                    }
                    crate::overlay::hotkey::finish_bare_win_press();
                    return;
                }
                if !overlay_visible
                    && should_suppress_hotkey_for_game_mode(&self.runtime_config)
                {
                    log_info(
                        "[nex] hotkey ignored because game mode is active for the foreground app",
                    );
                    crate::overlay::hotkey::finish_bare_win_press();
                    return;
                }
                let action = {
                    // Native ownership beats the logical flag: a missed
                    // Focused(true) (focus bouncing off a just-hidden
                    // window) leaves has_focus false while the overlay owns
                    // the foreground, and the toggle then loops
                    // FocusExisting forever instead of hiding.
                    #[cfg(target_os = "windows")]
                    let foreground_owned = {
                        let hwnd = self.overlay.hwnd();
                        hwnd != 0
                            && unsafe {
                                windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow(
                                ) as isize == hwnd
                            }
                    };
                    #[cfg(not(target_os = "windows"))]
                    let foreground_owned = false;
                    self.overlay_state
                        .on_hotkey(self.overlay.has_focus() || foreground_owned)
                };
                // Show-path latency telemetry (one line per toggle/show).
                let hotkey_at = Instant::now();
                log_info(&format!(
                    "[nex::debug] Hotkey: action={:?} has_focus={}",
                    action, self.overlay.has_focus(),
                ));
                match action {
                    HotkeyAction::ShowAndFocus => {
                        spawn_recent_documents_refresh(&self.service);
                        reconcile_suppressed_uninstall_titles(
                            &mut self.suppressed_uninstall_titles,
                        );
                        // Drop any stale status before the panel comes back.
                        // `hide*()` clears it, so a message can only be
                        // lingering from something set after the window went
                        // away (a failed launch, which now re-shows itself).
                        // ExternalShow does the same, so both show paths agree
                        // on what carries over between sessions: nothing.
                        self.overlay.set_status_text("");
                        // Reveal first. Everything below this line can page in
                        // after a long idle (a SQLite read, an icon lookup, a
                        // warm pass over the index), and doing any of it before
                        // the window is armed is what made the first hotkey
                        // press after an idle period take half a second.
                        let idle_show = self.overlay.query_text().trim().is_empty();
                        // The prime pushes state, and the host handles a state
                        // push as its own command - so priming first put that
                        // command in front of UiCommand::Show. Measured on the
                        // first show after an idle period: 135-220 ms between
                        // this point and the host receiving Show, against 1-4 ms
                        // when the prime had nothing to do (2026-11-21 20:12,
                        // 23:40, 2026-11-22 01:03). Reveal first, then build the
                        // idle content behind it; the page already holds the
                        // rows from the previous session.
                        let idle_content_resident = !self.quick_launch_items.is_empty();
                        if idle_show && !idle_content_resident {
                            // First show of the session: there is nothing to
                            // reveal yet, so the prime has to come first.
                            self.prime_idle_content();
                        }
                        self.overlay.show_and_focus_from(entry);
                        log_info(&format!(
                            "[nex] show_latency worker_ms={}",
                            hotkey_at.elapsed().as_millis()
                        ));
                        if idle_show {
                            if idle_content_resident {
                                self.prime_idle_content();
                            }
                            self.prepare_idle_content();
                        }
                        // Warm after the reveal: the pass protects the first
                        // keystroke, not the show, so it must not compete with
                        // the panel's own first paint. try_read(): if a writer
                        // holds the service, skip rather than queue behind it.
                        match self.service.try_read() {
                            Ok(guard) => guard.warm_search_cache(),
                            Err(_) => log_info("[nex] warm_search_cache deferred (index busy)"),
                        }
                        std::thread::spawn(|| {
                            crate::ipc::warm_index(crate::ipc::INDEXER_ENDPOINT)
                        });
                        // Fresh media state on every show: the overlay may
                        // reopen into a surviving media view, and Spotify may
                        // have quit while hidden. The push auto-closes the
                        // view if no session is active.
                        self.overlay.refresh_media();
                        if self.runtime_config.clipboard_enabled {
                            let cfg = self.runtime_config.clone();
                            std::thread::Builder::new()
                                .name("nex-clipboard-capture".into())
                                .spawn(move || {
                                    let _ = clipboard_history::maybe_capture_latest(&cfg);
                                })
                                .ok();
                        }
                    }
                    HotkeyAction::FocusExisting => {
                        // Overlay is visible but lost focus (e.g. Explorer
                        // reasserted foreground). Refocus the input without
                        // re-sending the Show command — avoids triggering a
                        // second show cycle and the associated focus-flap.
                        self.overlay.focus_search_input();
                    }
                    HotkeyAction::Hide => {
                        self.overlay.hide();
                        self.overlay.set_content_pending(false);
                        reset_overlay_session(
                            &self.overlay,
                            &mut self.current_results,
                            &mut self.selected_index,
                        );
                        self.pending_confirmation = None;
                        self.last_query.clear();
                        self.last_sent_generation = 0;
                        self.search_session.clear();
                        self.search_worker.clear_session();
                        // Drain any in-flight results still sitting in the
                        // channel so they don't overwrite the idle state on
                        // the next show.
                        while self.search_worker.try_recv().is_some() {}
                        maybe_apply_background_index_refresh(
                            &self.service,
                            &mut self.background_index_refresh,
                            &self.runtime_config,
                        );
                    }
                }
                crate::overlay::hotkey::finish_bare_win_press();
            }
            OverlayEvent::OpenAppLibrary => self.open_app_library(crate::overlay::model::LauncherEntry::Direct),
            OverlayEvent::OpenAppLibraryFromDock => self.open_app_library(crate::overlay::model::LauncherEntry::DockAllApps),
            OverlayEvent::AppLibraryReady => self.app_library_ready(),
            OverlayEvent::AppLibraryPage { revision, forward } => {
                if let Some(next) = self.overlay.adjacent_app_page(revision, forward) {
                    self.render_app_page(next);
                }
            }
            OverlayEvent::ExternalShow => {
                if self.overlay.app_library().is_some() {
                    self.overlay.focus_search_input();
                    return;
                }
                // The scheduled check runs every 5 hours, so a release published
                // just after one waited nearly the whole cycle before the Update
                // button appeared - which is the complaint: the button should be
                // there without restarting Nex. Opening the panel is the moment it
                // would be seen, so it is the moment worth asking at. Throttled,
                // and skipped when a check is already running.
                if crate::updater::panel_open_check_due(
                    crate::updater::last_check_at(),
                    Instant::now(),
                    crate::updater::panel_open_check_gap(),
                ) && crate::updater::begin_check()
                {
                    let event_tx_o = self.event_tx.clone();
                    std::thread::Builder::new()
                        .name("nex-update-check-on-show".into())
                        .spawn(move || {
                            let result = crate::updater::check_update_available(
                                crate::updater::UpdateChannel::Stable,
                            );
                            crate::updater::end_check();
                            crate::updater::note_check_finished(Instant::now());
                            let answer = match result {
                                crate::updater::UpdateCheck::Available { version } => {
                                    crate::runtime::log_info(&format!(
                                        "[nex] update available on open: v{version}"
                                    ));
                                    Some((true, Some(version)))
                                }
                                crate::updater::UpdateCheck::UpToDate { latest } => {
                                    Some((false, Some(latest)))
                                }
                                // The scheduled check owns failure reporting; one
                                // unreachable minute here must not clear the pill.
                                crate::updater::UpdateCheck::Failed { reason } => {
                                    crate::runtime::log_warn(&format!(
                                        "[nex] update check on open failed: {reason}"
                                    ));
                                    None
                                }
                            };
                            if let Some((available, latest)) = answer {
                                if crate::updater::should_push(
                                    crate::updater::last_pushed(),
                                    available,
                                ) {
                                    crate::updater::note_pushed(available);
                                    let _ = event_tx_o.send(OverlayEvent::UpdateAvailable {
                                        available,
                                        latest,
                                    });
                                }
                            }
                        })
                        .ok();
                }
                spawn_recent_documents_refresh(&self.service);
                reconcile_suppressed_uninstall_titles(&mut self.suppressed_uninstall_titles);
                // Same order as the hotkey show: reveal from memory, then load.
                let idle_show = self.overlay.query_text().trim().is_empty();
                if idle_show {
                    self.prime_idle_content();
                }
                // Drop any stale status (e.g. "Settings applied") left by a
                // config reload so it can't linger into the next show.
                self.overlay.set_status_text("");
                self.overlay.show_and_focus();
                self.overlay_state.set_visible(true);
                if idle_show {
                    self.prepare_idle_content();
                }
                if let Ok(guard) = self.service.try_read() {
                    guard.warm_search_cache();
                }
                std::thread::spawn(|| {
                    crate::ipc::warm_index(crate::ipc::INDEXER_ENDPOINT)
                });
                // Same as ShowAndFocus: revalidate media on show so a
                // surviving media view closes promptly if playback ended
                // while hidden.
                self.overlay.refresh_media();
                if self.runtime_config.clipboard_enabled {
                    let cfg = self.runtime_config.clone();
                    std::thread::Builder::new()
                        .name("nex-clipboard-capture".into())
                        .spawn(move || {
                            let _ = clipboard_history::maybe_capture_latest(&cfg);
                        })
                        .ok();
                }
            }
            OverlayEvent::ExternalQuit => {
                QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                self.overlay.hide_now();
                self.last_query.clear();
                self.last_sent_generation = 0;
                self.search_session.clear();
                self.search_worker.clear_session();
                while self.search_worker.try_recv().is_some() {}
                self.overlay.quit_if_running();
            }
            OverlayEvent::TrayToggleGameMode => {
                toggle_game_mode_from_tray(&self.overlay, &mut self.runtime_config);
                self.tray.game_mode(self.runtime_config.game_mode_enabled);
                // The strip's menu row spells the state out ("Game Mode: Off" and a
                // tick), so it is *content*, not a style: without this push the row
                // kept the state it was sent at spawn until a restart, which made a
                // working toggle look like a dead one.
                self.push_bar_config();
            }
            // An intentional presentation handoff is not a request to
            // reveal Explorer. Only the independent shortcut can bridge it.
            OverlayEvent::YieldDockTaskbar => self.dock.transition(),
            #[cfg(feature = "gpui-panel")]
            OverlayEvent::NativeLauncherUnavailable => self.sync_desktop(),
            OverlayEvent::RestoreWindowsTaskbar => {
                self.tray.guard.revoke();
                self.runtime_config.dock_enabled = Some(false);
                self.runtime_config.taskbar_gate_enabled = false;
                // Revoke before doing any potentially blocking disk I/O.
                self.sync_desktop();
                // Even a read-only config must not trap this session.
                let saved = self.save_config_and_prevent_reload();
                if let Err(error) = &saved {
                    log_warn(&format!("[nex] restored taskbar for this session; {error}"));
                }
                if self.settings_open {
                    self.settings_feedback(crate::settings_snapshot::Feedback::DockRestored(saved.is_ok()));
                }
            }
            OverlayEvent::SetDockAutoHide(on) => {
                let previous = self.runtime_config.dock_auto_hide;
                if previous != on {
                    self.runtime_config.dock_auto_hide = on;
                    if let Err(error) = crate::config::write_user_template(
                        &self.runtime_config,
                        &self.runtime_config.config_path,
                    ) {
                        self.runtime_config.dock_auto_hide = previous;
                        crate::logging::warn(&format!(
                            "[nex] failed to persist dock auto-hide: {error}"
                        ));
                    } else {
                        // Start from the pointer again: turning it on should not
                        // keep a stale "revealed" from the last session.
                        self.dock.reset_peek();
                    }
                    // The bar's Display switch is content; show what was saved.
                    self.push_bar_config();
                }
            }
            OverlayEvent::OpenSettings => {
                #[cfg(feature = "gpui-panel")]
                if let Some(session) = &self.native_settings {
                    session.raise(self.overlay.hide_for_settings());
                    return;
                }
                self.settings_opening = !self.settings_open || self.settings_opening;
                self.settings_open = true;
                let native = crate::overlay::host::native_dock_replacement_requested();
                if native {
                    // Queue Dock concealment before Hide can re-present it.
                    // Settings and Dock share an owner loop. Resume Dock
                    // only when Settings has opened or the handoff failed.
                    self.sync_desktop();
                }
                #[cfg(feature = "gpui-panel")]
                let handoff = self.overlay.hide_for_settings();
                log_info("[nex] settings open — hotkey suppressed");
                let theme = crate::overlay::platform::detect_system_theme();
                if !native {
                    self.sync_desktop();
                }
                #[cfg(feature = "gpui-panel")]
                {
                    // Launcher rollback and comparison do not own Settings.
                    // A failed send cannot have queued a close; release now,
                    // before a second Open can observe stale suppression.
                    self.native_settings = crate::overlay::gpui_host::settings::Session::open(
                        &self.runtime_config, self.dock_requested(), self.dock_status,
                        theme, self.event_tx.clone(), handoff,
                    );
                    if self.native_settings.is_none() {
                        log_warn("[gpui] native Settings unavailable");
                        self.finish_settings_close();
                    }
                }
            }
            OverlayEvent::CheckUpdates => {
                self.overlay.set_status_text("Updating...");
                let event_tx = self.event_tx.clone();
                std::thread::Builder::new()
                    .name("nex-update-button".into())
                    .spawn(move || {
                        // Check in process, then start the engine only when
                        // there is something to install. A detached engine
                        // cannot report back - it stops this process as its
                        // first real step - so the answer has to be decided
                        // here, where the user can still be told.
                        let message = match crate::updater::check_update_available(
                            crate::updater::UpdateChannel::Stable,
                        ) {
                            crate::updater::UpdateCheck::UpToDate { latest } => {
                                format!("Up to date (v{latest})")
                            }
                            crate::updater::UpdateCheck::Available { version } => {
                                match crate::updater::launch_native_updater() {
                                    Ok(_) => format!("Updating to v{version}..."),
                                    Err(error) => {
                                        format!("Could not start the update: {error}")
                                    }
                                }
                            }
                            crate::updater::UpdateCheck::Failed { reason } => {
                                format!("Update check failed: {reason}")
                            }
                        };
                        log_info(&format!("[nex] update button result: {message}"));
                        let _ = event_tx.send(OverlayEvent::UpdateStatus(message));
                    })
                    .ok();
            }
            OverlayEvent::UpdateAvailable { available, latest } => {
                self.overlay.set_update_available(available);
                log_info(&format!("[nex] update_available={}", available));
                // The strip says which release, when the check named one: a dot with
                // no version is a nag, and the version is what makes it actionable.
                self.bar_update = if available { latest } else { None };
                self.push_bar_config();
                // Detecting a release is not installing it. Setting the
                // pending version here made the What's New pill appear while
                // an older version was running, and the view then showed the
                // *new* release's notes for a build that did not contain it —
                // which the user saw again after updating, twice for one
                // release. `check_pending` asks the right question instead:
                // has the version actually running been seen? The detected
                // version is deliberately not part of the notes path.
            }
            OverlayEvent::WhatsNew => {
                // Fetching is not reading. Recording the version here spent
                // the pending state before the page had been painted, so a
                // panel that hid between the click and the first frame left
                // the release unread and unofferable. WhatsNewSeen carries
                // that confirmation instead.
                if let Some(version) = self.overlay.whats_new_pending() {
                    // Baked at compile time, so there is nothing to wait for:
                    // sending it straight through removes a thread and the
                    // window where the view sat empty until a network call
                    // answered.
                    let json = serde_json::json!({
                        "whatsNew": {
                            "version": version,
                            "markdown": crate::whats_new::notes_markdown(),
                            "hero": crate::whats_new::hero_uri(),
                        },
                    })
                    .to_string();
                    let _ = self.event_tx.send(OverlayEvent::WhatsNewReady(json));
                }
            }
            OverlayEvent::GpuiWhatsNewSeen(version) => {
                if self.overlay.whats_new_pending().as_deref() == Some(version.as_str()) {
                    crate::whats_new::mark_seen(&version);
                    self.overlay.clear_whats_new_pending();
                }
            }
            OverlayEvent::WhatsNewSeen => {
                // The page has been on screen with the panel visible.
                if let Some(version) = self.overlay.whats_new_pending() {
                    crate::whats_new::mark_seen(&version);
                    self.overlay.clear_whats_new_pending();
                    log_info(&format!("[nex] whats-new seen for v{version}"));
                }
            }
            OverlayEvent::WhatsNewReady(json) => {
                self.overlay.push_whats_new(json);
            }
            OverlayEvent::WhatsNewRelease => {
                // The repository comes from the crate metadata, so a rename
                // does not leave a dead link in the page, and the version is
                // the one actually running rather than whatever the notes say.
                let url = format!(
                    "{}/releases/tag/v{}",
                    env!("CARGO_PKG_REPOSITORY"),
                    env!("CARGO_PKG_VERSION")
                );
                match crate::action_executor::launch_open_target(&url) {
                    Ok(()) => log_info(&format!("[nex] opened release page: {url}")),
                    Err(error) => {
                        log_warn(&format!("[nex] could not open release page {url}: {error}"))
                    }
                }
            }
            OverlayEvent::ChatState => {
                self.overlay.push_chat(
                    serde_json::json!({ "chatConfig": crate::chat::public_config() }).to_string(),
                );
            }
            OverlayEvent::ChatConfigure(raw) => {
                let update = match crate::chat::configure(&raw) {
                    Ok(config) => serde_json::json!({ "chatConfig": config, "chatConfigureResult": { "ok": true } }),
                    Err(error) => serde_json::json!({ "chatConfigureResult": { "ok": false, "error": error } }),
                };
                self.overlay.push_chat(update.to_string());
            }
            OverlayEvent::ChatSend(raw) => {
                let overlay = self.overlay.clone();
                crate::chat::start(raw, move |message| {
                    overlay.push_chat(message.to_string());
                });
            }
            OverlayEvent::ChatConnect(provider) => {
                let overlay = self.overlay.clone();
                crate::chat::connect(&provider, move |update| {
                    overlay.push_chat(update.to_string());
                });
            }
            OverlayEvent::ChatDisconnect => {
                let overlay = self.overlay.clone();
                let _ = std::thread::Builder::new()
                    .name("nex-chat-disconnect".into())
                    .spawn(move || {
                        crate::chat::disconnect(move |update| {
                            overlay.push_chat(update.to_string());
                        });
                    });
            }
            OverlayEvent::ChatFetchModels(raw) => {
                let overlay = self.overlay.clone();
                let _ = std::thread::Builder::new()
                    .name("nex-chat-model-list".into())
                    .spawn(move || {
                        let update = match crate::chat::fetch_models(&raw) {
                            Ok(update) => update,
                            Err(error) => serde_json::json!({ "chatError": error }),
                        };
                        overlay.push_chat(update.to_string());
                    });
            }
            OverlayEvent::ChatConfirmAction(request_id, accept, all) => {
                // Refuse silently when nothing is pending or the id is stale;
                // the UI already shows the card, so a wrong id is a bug in the
                // page, not something to report as an error.
                if !crate::chat::confirm_action(&request_id, accept, all) {
                    crate::runtime::log_info(
                        "[nex][chat] ignored a confirmation that matched no pending action",
                    );
                }
            }
            OverlayEvent::ChatCancel(request_id) => {
                if crate::chat::cancel(&request_id) {
                    self.overlay.push_chat(
                        serde_json::json!({
                            "chatCancelled": true,
                            "requestId": request_id
                        })
                        .to_string(),
                    );
                }
            }
            OverlayEvent::OpenExternal(url) => {
                open_url_in_browser(&url);
            }
            OverlayEvent::SaveSettings(raw) => {
                match crate::settings_snapshot::apply_desktop(&self.runtime_config, &raw, self.dock_requested()) {
                    Ok(updated) => {
                        let hotkey_changed = updated.hotkey != self.runtime_config.hotkey;
                        let new_hotkey = updated.hotkey.clone();
                        match crate::settings_snapshot::save(&updated) {
                            Ok(()) => {
                                // Apply the hotkey now instead of waiting for
                                // the config-file poller: that runs inside the
                                // Tick branch behind service.try_write(), which
                                // can stay contended for a long time while the
                                // settings window is up (hence "needs a
                                // restart"). The poller is idempotent — it will
                                // see the same values and diff to nothing.
                                if hotkey_changed {
                                    self.runtime_config.hotkey = new_hotkey.clone();
                                    if crate::overlay::hotkey::update_live_hotkey(&new_hotkey) {
                                        log_info(&format!(
                                            "[nex] hotkey applied immediately on save: '{new_hotkey}'"
                                        ));
                                    } else {
                                        log_info(&format!(
                                            "[nex] hotkey save: regenerating the elevated helper for '{new_hotkey}'"
                                        ));
                                        self.reregister_hotkey_listener(&new_hotkey);
                                    }
                                }
                                // Adopt the saved config wholesale and sync
                                // the watcher so the poller skips this save
                                // (everything below already applied above).
                                if updated.dock_auto_hide != self.runtime_config.dock_auto_hide {
                                    self.dock.reset_peek();
                                }
                                self.runtime_config = updated.clone();
                                // Apply immediately, even with Settings open. No startup
                                // flag, config-watcher tick or AppBar restart required.
                                self.sync_desktop();
                                self.max_results = self.runtime_config.max_results as usize;
                                if let Ok(mut cfg) = self.shared_config.write() {
                                    *cfg = self.runtime_config.clone();
                                }
                                self.config_generation += 1;
                                // The sync above is current for this generation,
                                // so the next housekeeping pass has nothing to do.
                                self.shared_config_generation = self.config_generation;
                                self.search_worker.clear_session();
                                self.overlay.set_grid_view(self.runtime_config.grid_view);
                                self.overlay.set_compact_view(
                                    !self.runtime_config.view_mode.shows_idle_feed(),
                                );
                                self.overlay.set_panel_background(
                                    self.runtime_config.panel_background,
                                );
                                self.push_bar_config();
                                // Switching between compact and expanded
                                // changes the idle panel, so repaint it now
                                // instead of waiting for the next show.
                                if self.overlay.query_text().trim().is_empty() {
                                    self.show_idle_or_quick_launch();
                                }
                                if let Ok(meta) = std::fs::metadata(&updated.config_path) {
                                    if let Ok(mtime) = meta.modified() {
                                        self.config_watcher.last_modified = Some(mtime);
                                        self.config_watcher.last_checked = std::time::Instant::now();
                                    }
                                }
                                self.settings_feedback(crate::settings_snapshot::Feedback::Saved(Ok(())));
                            }
                            Err(e) => self.settings_feedback(crate::settings_snapshot::Feedback::Saved(Err(e))),
                        }
                    }
                    Err(e) => self.settings_feedback(crate::settings_snapshot::Feedback::Saved(Err(e))),
                }
            }
            OverlayEvent::SettingsOpened => {
                if std::mem::take(&mut self.settings_opening)
                    && crate::overlay::host::native_dock_replacement_requested()
                {
                    self.sync_desktop();
                }
            }
            OverlayEvent::SettingsClosed => self.finish_settings_close(),

            OverlayEvent::TrayCheckForUpdates => {
                // The menu item is called "Check for Updates", so it checks. It
                // used to start installing the moment it found a release, which
                // made it unsafe to run on a schedule: a background check would
                // have been able to stop Nex and replace it while the user was
                // typing. Installing is now only ever the panel's Update button,
                // which the user presses.
                self.overlay.set_status_text("Checking for updates...");
                let event_tx = self.event_tx.clone();
                std::thread::Builder::new()
                    .name("nex-updater-check".into())
                    .spawn(move || {
                        let message = match crate::updater::check_update_available(
                            crate::updater::UpdateChannel::Stable,
                        ) {
                            crate::updater::UpdateCheck::UpToDate { latest } => {
                                format!("Up to date (v{latest})")
                            }
                            crate::updater::UpdateCheck::Available { version } => {
                                let _ = event_tx.send(OverlayEvent::UpdateAvailable {
                                    available: true,
                                    latest: Some(version.clone()),
                                });
                                format!("v{version} is available")
                            }
                            crate::updater::UpdateCheck::Failed { reason } => {
                                format!("Update check failed: {reason}")
                            }
                        };
                        log_info(&format!("[nex] updater result: {message}"));
                        let _ = event_tx.send(OverlayEvent::UpdateStatus(message));
                    })
                    .ok();
            }
            OverlayEvent::UpdateStatus(text) => {
                if text.starts_with("Updated") || text.starts_with("Up to date") {
                    self.overlay.set_update_available(false);
                }
                self.overlay.set_status_text(&text);
            }
            OverlayEvent::GpuiPower(expected, intent) => {
                if self.pending_confirmation.is_some() && intent != crate::overlay::power_menu::Intent::Back { return; }
                if let Some(action) = self.overlay.apply_power_intent(expected, intent) {
                    // Same typed command executor used by command search. The host's state
                    // machine has already consumed a current, explicit confirmation for
                    // restart, shutdown and log out; there is no UI-provided command text.
                    self.overlay.hide_sync();
                    self.overlay_state.on_escape();
                    let item = SearchItem::new(action.id(), "action", "", "");
                    match execute_action_selection(&self.runtime_config, &self.plugin_registry, &item, &self.overlay) {
                        Ok(_) => {
                            reset_overlay_session(&self.overlay, &mut self.current_results, &mut self.selected_index);
                            self.last_query.clear();
                            self.last_sent_generation = 0;
                            self.search_session.clear();
                            self.search_worker.clear_session();
                        }
                        Err(error) => self.report_action_failure(&format!("Power action failed: {error}")),
                    }
                }
            }
            OverlayEvent::TrayLock => {
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::lock() {
                        log_warn(&format!("[nex] tray lock failed: {error}"));
                    }
                });
            }
            OverlayEvent::TraySleep => {
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::sleep() {
                        log_warn(&format!("[nex] tray sleep failed: {error}"));
                    }
                });
            }
            OverlayEvent::TrayShutdown => {
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::confirm_and_shutdown() {
                        log_warn(&format!("[nex] tray shutdown failed: {error}"));
                    }
                });
            }
            OverlayEvent::TrayRestart => {
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::confirm_and_restart() {
                        log_warn(&format!("[nex] tray restart failed: {error}"));
                    }
                });
            }
            OverlayEvent::TraySignOut => {
                // Session ends — hide the overlay before DWM teardown.
                self.overlay.hide_sync();
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::sign_out() {
                        log_warn(&format!("[nex] tray sign out failed: {error}"));
                    }
                });
            }
            // Confirmed in the overlay — execute immediately.
            // Hide first and wait for it: during a shutdown/restart the
            // DWM/COM teardown can hit WebView2 with E_OUTOFMEMORY-style
            // errors while the window is still composited.
            OverlayEvent::PowerMenuShutdown => {
                self.overlay.hide_sync();
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::shutdown() {
                        log_warn(&format!("[nex] power menu shutdown failed: {error}"));
                    }
                });
            }
            OverlayEvent::PowerMenuRestart => {
                self.overlay.hide_sync();
                std::thread::spawn(move || {
                    if let Err(error) = crate::power_actions::restart() {
                        log_warn(&format!("[nex] power menu restart failed: {error}"));
                    }
                });
            }
            OverlayEvent::FocusSearchInput => {
                self.overlay.focus_search_input();
            }
            OverlayEvent::DockScanReady => {
                // The event carries no window titles or paths (including in debug logs).
                let fresh = self.dock_inventory.as_mut().and_then(|inv| inv.take());
                if self.dock.shown() {
                    if let Some(fresh) = fresh {
                        if !self.overlay.is_visible() {
                            let missing: Vec<_> = fresh.iter().filter(|g| g.icon.is_none())
                                .map(|g| g.path.clone()).collect();
                            if !missing.is_empty() {
                                self.overlay.prefetch_icons(missing);
                            }
                        }
                        if let Some(snapshot) = crate::dock_snapshot::DockSnapshot::changed(self.dock_snapshot.as_deref(), fresh) {
                            let snapshot = Arc::new(snapshot);
                            self.overlay.set_dock_groups(snapshot.clone());
                            self.dock_snapshot = Some(snapshot);
                        }
                    } else {
                        // A scan from before disable/re-enable just finished.
                        // Request a current one now, not on another timer tick.
                        self.request_dock_scan();
                    }
                }
            }
            OverlayEvent::Tick => {
                // Reap a player which lost its Explorer surface or decoder.
                // Use this existing tick instead of another polling thread.
                crate::wallpaper::active();
                self.sync_desktop();
                // Game mode means never surface the progress window. Showing
                // any top-level window while a game holds exclusive fullscreen
                // drops the game out of it, and game mode exists to prevent
                // exactly that kind of interruption.
                let action = if self.runtime_config.game_mode_enabled {
                    crate::indexing_progress::ProgressWindowAction::None
                } else {
                    self.progress_window_gate
                        .observe(crate::indexing_progress::latest_indexer_progress())
                };
                self.overlay.set_indexing_progress(action);
                // Periodic background tasks
                // Updates are checked on startup only, not periodically
                static MEDIA_REFRESH_TICKS: AtomicU64 = AtomicU64::new(0);
                // Refresh now-playing state ~2/s while the overlay is
                // visible so the media view progress bar and play state
                // stay live without a full state push. The page also
                // interpolates locally between pushes.
                if self.overlay.is_visible()
                    && MEDIA_REFRESH_TICKS.fetch_add(1, Ordering::Relaxed) % 2 == 0
                {
                    self.overlay.refresh_media();
                }
            }
            OverlayEvent::MediaToggle => {
                media_control(crate::media::MediaAction::Toggle, &self.overlay);
            }
            OverlayEvent::MediaNext => {
                media_control(crate::media::MediaAction::Next, &self.overlay);
            }
            OverlayEvent::MediaPrev => {
                media_control(crate::media::MediaAction::Prev, &self.overlay);
            }
            #[cfg(feature = "gpui-panel")]
            OverlayEvent::MediaTransportFor(key, intent) => {
                self.overlay.queue_media_transport(key, intent);
            }
            OverlayEvent::MediaRefresh => {
                self.overlay.refresh_media();
            }
            OverlayEvent::MediaSeek(position_ms) => {
                media_control(
                    crate::media::MediaAction::Seek(position_ms as f64 / 1000.0),
                    &self.overlay,
                );
            }
            OverlayEvent::MediaVolume(percent) => {
                media_control(
                    crate::media::MediaAction::Volume((percent.min(100) as f32) / 100.0),
                    &self.overlay,
                );
            }
            OverlayEvent::MediaMute => {
                let muted = crate::media::volume_state()
                    .map(|(_, muted)| !muted)
                    .unwrap_or(true);
                media_control(crate::media::MediaAction::Mute(muted), &self.overlay);
            }
            OverlayEvent::MediaSession(key) => {
                // Pinning is lock-only (no WinRT) — safe inline, then a
                // fresh snapshot so the view flips immediately.
                crate::media::select_session(&key);
                self.overlay.refresh_media();
            }
            OverlayEvent::ClipboardBack { show, rows_revision, query } => {
                self.overlay.back_from_clipboard(show, rows_revision, &query);
            }
            OverlayEvent::Escape => {
                if self.overlay.is_chat_file_picker_active() {
                    log_info("[nex] ignored overlay dismissal while native chat file picker is active");
                    return;
                }
                self.dismiss_overlay();
            }
            #[cfg(feature = "gpui-panel")]
            OverlayEvent::NativeForegroundLost(show) => {
                if !self.overlay.is_chat_file_picker_active()
                    && self.overlay.native_foreground_departed(show)
                {
                    self.dismiss_overlay_with_foreground_policy(true);
                }
            }
            OverlayEvent::OutsideClick => {
                // Genuine click, never a flap: close a stale picker and
                // hide on this event, no settle delays.
                if self.overlay.is_chat_file_picker_active() {
                    log_info("[nex] outside click: closing picker and hiding at once");
                    self.overlay.cancel_chat_picker();
                }
                self.dismiss_overlay();
            }
            OverlayEvent::QueryChanged(query) => {
                if self.overlay.app_library().is_some() {
                    if self.overlay.query_revision_for(&query).is_some() {
                        self.render_app_page(0);
                    }
                    return;
                }
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    // An already superseded idle event must not reset a live search.
                    if self.overlay.query_revision_for("").is_none() {
                        return;
                    }
                    // Query cleared — show Quick Launch or idle state
                    self.current_results.clear();
                    self.current_rows.clear();
                    self.selected_index = 0;
                    self.last_query.clear();
                    self.last_sent_generation = self.last_sent_generation.wrapping_add(1);
                    self.pending_confirmation = None;
                    self.apps_expanded = None;
                    self.pending_show_all = None;
                    // Clearing the query invalidated completion under the state lock.
                    // Reload Quick Launch items to ensure fresh data
                    self.load_quick_launch_items();
                    self.show_idle_or_quick_launch();
                    return;
                }
                // New query text collapses the "Show all apps" expansion.
                if self.apps_expanded.as_deref() != Some(trimmed) {
                    self.apps_expanded = None;
                }
                apply_query_change(
                    query,
                    &self.overlay,
                    &self.search_worker,
                    &self.runtime_config,
                    self.config_generation,
                    self.max_results,
                    &mut self.pending_confirmation,
                    &mut self.current_results,
                    &mut self.selected_index,
                    &mut self.last_query,
                    &mut self.last_query_revision,
                    &mut self.last_sent_generation,
                );
            }
            OverlayEvent::SearchResultsReady => {
                // A search queued for the command which opened clipboard
                // history must not overwrite it. A later edit owns a new
                // generation even if its final text is the same command.
                if self.overlay.app_library().is_some() || self.overlay.clipboard_owns_current_query() {
                    let _ = self.search_worker.try_recv();
                    return;
                }
                // Don't apply results from stale pre-hide searches
                // that complete after the overlay is re-shown with
                // an empty query.
                if self.overlay.query_text().trim().is_empty() {
                    let _ = self.search_worker.try_recv();
                    return;
                }
                apply_search_results(
                    &self.search_worker,
                    &self.overlay,
                    &self.runtime_config,
                    &self.background_index_refresh,
                    &self.suppressed_uninstall_titles,
                    &mut self.current_results,
                    &mut self.current_rows,
                    &mut self.current_rows_source,
                    &mut self.selected_index,
                    self.last_sent_generation,
                    &mut self.last_applied_generation,
                    self.config_generation,
                    self.apps_expanded.as_deref(),
                );
                self.fetch_current_website_favicons();
            }
            OverlayEvent::ShowAllAppsFillRest => {
                // Expansion was cancelled (query changed / escaped) before
                // the remainder timer fired — drop it.
                let Some((source, pending)) = self.pending_show_all.take() else {
                    return;
                };
                if self.apps_expanded.is_none() || source != self.current_rows_source {
                    return;
                }
                // Append-only: existing rows keep their exact positions.
                for item in pending {
                    self.current_results.push(item.clone());
                    let idx = self.current_results.len() - 1;
                    self.current_rows.push(result_row(
                        &item,
                        idx,
                        OverlayRowRole::Item,
                        false,
                    ));
                }
                self.push_current_rows();
            }
            submit @ (OverlayEvent::Submit | OverlayEvent::SubmitGpui { .. }) => {
                // Keep the validated index and query local to this dispatch.
                // A later renderer selection must not redirect this action.
                let (list_selection, submit_query, gpui_target) = match submit {
                    OverlayEvent::SubmitGpui { rows_revision, row_index, query } => {
                        let Some(target) = self.overlay.select_gpui_row(rows_revision, row_index, &query) else {
                            return;
                        };
                        (Some(row_index), query.to_string(), Some(target))
                    }
                    _ => (self.overlay.selected_index(), self.overlay.query_text(), None),
                };
                if self.overlay.app_library().is_some() {
                    if let Some(index) = gpui_target.filter(|row| row.role == OverlayRowRole::Item)
                        .and_then(|row| row.result_index)
                    {
                        self.launch_library_app(index);
                    }
                    return;
                }
                if let Some(path) = gpui_target.as_ref().and_then(|row| row.quick_launch_path.as_deref()) {
                    self.launch_quick_launch_item(path);
                    return;
                }
                // The WebView submits its idle selection by position. GPUI
                // has already resolved its idle path from the painted snapshot.
                if gpui_target.is_none() && submit_query.trim().is_empty() {
                    if let Some(item) = list_selection.and_then(|i| self.quick_launch_items.get(i)) {
                        let path = item.path.clone();
                        self.launch_quick_launch_item(&path);
                        return;
                    }
                }

                // "Show all apps" entry — re-run the query apps-only.
                if let Some(list_selection) = list_selection {
                    let role = match gpui_target.as_ref() {
                        Some(row) => Some(row.role),
                        None => self.current_rows.get(list_selection).map(|r| r.role),
                    };
                    if role == Some(OverlayRowRole::ShowAllApps) {
                        self.expand_all_apps();
                        return;
                    }
                }

                // Clipboard rows are separate from search results. GPUI
                // carries the id validated in the snapshot, even with an
                // empty query and populated Quick Launch.
                let clipboard_entry = match gpui_target.as_ref() {
                    Some(row) => row.clipboard_entry.clone(),
                    None => list_selection.and_then(|index| {
                        self.overlay.rows().get(index)
                            .filter(|row| row.role == OverlayRowRole::ClipboardHistory)
                            .map(|row| row.path.clone())
                    }),
                };
                if let Some(entry_id) = clipboard_entry {
                    self.overlay.hide();
                    self.overlay_state.on_escape();
                    match clipboard_history::copy_result_to_clipboard(
                        &self.runtime_config,
                        &format!("clipboard:{entry_id}"),
                    ) {
                        Ok(()) => {}
                        Err(error) => {
                            self.report_action_failure(&format!(
                                "Copy failed: {error}"
                            ));
                        }
                    }
                    reset_overlay_session(
                        &self.overlay,
                        &mut self.current_results,
                        &mut self.selected_index,
                    );
                    self.last_query.clear();
                    self.last_sent_generation = 0;
                    self.search_session.clear();
                    self.search_worker.clear_session();
                    return;
                }

                if self.current_results.is_empty() {
                    if submit_query.trim().is_empty() {
                        set_idle_overlay_state(&self.overlay);
                        self.overlay.show_placeholder_hint(STATUS_ROW_TYPE_TO_SEARCH);
                    } else {
                        let parsed_query = ParsedQuery::parse(
                            submit_query.trim(),
                            self.runtime_config.search_dsl_enabled,
                        );
                        set_status_row_overlay_state(
                            &self.overlay,
                            if parsed_query.command_mode {
                                STATUS_ROW_NO_COMMAND_RESULTS
                            } else {
                                STATUS_ROW_NO_RESULTS
                            },
                        );
                    }
                    return;
                }

                if let Some(list_selection) = list_selection {
                    let mapped = match gpui_target.as_ref() {
                        Some(row) => row.result_index.unwrap_or(list_selection),
                        None => self.current_rows.get(list_selection)
                            .and_then(|r| r.result_index)
                            .unwrap_or(list_selection),
                    };
                    if gpui_target.is_some() && mapped >= self.current_results.len() {
                        return;
                    }
                    self.selected_index = mapped.min(self.current_results.len() - 1);
                }

                let selected = &self.current_results[self.selected_index];
                if self.pending_confirmation.is_some() {
                    let selected_id = selected.id.clone();
                    let is_confirm = selected_id == ACTION_UNINSTALL_CONFIRM_ID
                        || selected_id == ACTION_POWER_CONFIRM_ID;
                    let is_cancel = selected_id == ACTION_UNINSTALL_CANCEL_ID
                        || selected_id == ACTION_POWER_CANCEL_ID;

                    if is_confirm {
                        let Some(pending) = self.pending_confirmation.take() else {
                            return;
                        };
                        if let Some(shown_at) = self.pending_confirmation_shown_at.take() {
                            log_info(&format!(
                                "[nex] uninstall confirm accepted after {}ms",
                                shown_at.elapsed().as_millis()
                            ));
                        }
                        match pending.kind {
                            ConfirmationKind::Uninstall => {
                                let Some(uninstall_action) = pending.uninstall_action.as_ref() else {
                                    log_warn("[nex] confirm uninstall without pending uninstall action; ignoring");
                                    return;
                                };
                                self.overlay.hide_now();
                                self.overlay_state.on_escape();
                                let outcome = if let Some(origin) = pending.context_uninstall.as_ref() {
                                    origin.execute_confirmed()
                                } else {
                                    execute_action_selection(
                                        &self.runtime_config, &self.plugin_registry, uninstall_action, &self.overlay,
                                    )
                                };
                                match outcome {
                                    Ok(reset) => {
                                        track_uninstall_title_suppression(
                                            &mut self.suppressed_uninstall_titles,
                                            uninstall_action.title.as_str(),
                                        );
                                        if let Some(target_title) = uninstall_target_title_from_action_title(uninstall_action.title.as_str()) {
                                            // The lookup must not outlive its guard:
                                            // the try_write() below needs the readers
                                            // gone. Same trap as the context-menu path.
                                            let guard = self.service_read_for_action("uninstall delete");
                                            let _ = guard.delete_item_by_path_or_title(&target_title);
                                        }
                                        // The row can outlive the delete when the
                                        // registry title and the shell title differ,
                                        // and then it stayed searchable for as long
                                        // as the next app pass took. Ask for that
                                        // pass now: the panel is hidden, so the few
                                        // hundred milliseconds do not show.
                                        if let Ok(mut service) = self.service.try_write() {
                                            if let Err(error) = service.invalidate_provider_stamp("start-menu-apps") {
                                                log_warn(&format!(
                                                    "[nex] uninstall could not invalidate the app provider stamp: {error}"
                                                ));
                                            }
                                            // The uninstall list is a five-minute cache
                                            // and it still contains the entry that was
                                            // just removed.
                                            crate::uninstall_registry::invalidate_caches();
                                            match service.rebuild_application_index_with_report() {
                                                Ok(report) => log_info(&format!(
                                                    "[nex] uninstall refresh: upserted={} removed={}",
                                                    report.upserted_total, report.removed_total
                                                )),
                                                Err(error) => log_warn(&format!(
                                                    "[nex] uninstall refresh failed: {error}"
                                                )),
                                            }
                                        } else {
                                            // The indexer owns the app pass and usually
                                            // holds the lock; the watcher's follow-up
                                            // passes prune the row instead.
                                            log_info(
                                                "[nex] uninstall refresh deferred to the app watcher (service busy)",
                                            );
                                        }
                                        self.overlay.set_status_text("");
                                        if reset {
                                            reset_overlay_session(
                                                &self.overlay,
                                                &mut self.current_results,
                                                &mut self.selected_index,
                                            );
                                            self.last_query.clear();
                                            self.last_sent_generation = 0;
                                            self.search_session.clear();
                                            self.search_worker.clear_session();
                                        }
                                    }
                                    Err(error) => {
                                        if should_suppress_failed_uninstall(error.as_str()) {
                                            track_uninstall_title_suppression(
                                                &mut self.suppressed_uninstall_titles,
                                                uninstall_action.title.as_str(),
                                            );
                                            self.current_results = pending.previous_results;
                                            filter_suppressed_uninstall_results(
                                                &mut self.current_results,
                                                &self.suppressed_uninstall_titles,
                                            );
                                            self.selected_index = pending
                                                .previous_selected_index
                                                .min(self.current_results.len().saturating_sub(1));
                                            if self.current_results.is_empty() {
                                                set_status_row_overlay_state(
                                                    &self.overlay,
                                                    if pending.previous_command_mode {
                                                        STATUS_ROW_NO_COMMAND_RESULTS
                                                    } else {
                                                        STATUS_ROW_NO_RESULTS
                                                    },
                                                );
                                            } else {
                                                let rows = overlay_rows_ext(
                                                    &self.current_results,
                                                    pending.previous_command_mode,
                                                    !pending.previous_command_mode
                                                        && SHOW_ALL_APPS_ENTRY,
                                                );
                                                self.current_rows = rows;
                                                self.push_current_rows();
                                            }
                                            self.overlay.set_status_text(
                                                "Uninstall entry is stale and was hidden",
                                            );
                                        } else {
                                            self.pending_confirmation = Some(pending);
                                            self.report_action_failure(&format!(
                                                "Launch error: {error}"
                                            ));
                                        }
                                    }
                                }
                            }
                            ConfirmationKind::Shutdown | ConfirmationKind::Restart | ConfirmationKind::SignOut => {
                                self.overlay.hide_now();
                                self.overlay_state.on_escape();
                                let action_id = match pending.kind {
                                    ConfirmationKind::Shutdown => crate::action_registry::ACTION_SHUTDOWN_ID,
                                    ConfirmationKind::Restart => crate::action_registry::ACTION_RESTART_ID,
                                    ConfirmationKind::SignOut => crate::action_registry::ACTION_SIGN_OUT_ID,
                                    _ => unreachable!(),
                                };
                                let power_item = SearchItem::new(action_id, "action", "", "");
                                match execute_action_selection(
                                    &self.runtime_config,
                                    &self.plugin_registry,
                                    &power_item,
                                    &self.overlay,
                                ) {
                                    Ok(reset) => {
                                        if reset {
                                            reset_overlay_session(
                                                &self.overlay,
                                                &mut self.current_results,
                                                &mut self.selected_index,
                                            );
                                            self.last_query.clear();
                                            self.last_sent_generation = 0;
                                            self.search_session.clear();
                                            self.search_worker.clear_session();
                                        }
                                    }
                                    Err(_) => {
                                        self.pending_confirmation = Some(pending);
                                        self.report_action_failure("Power action failed");
                                    }
                                }
                            }
                        }
                        return;
                    }

                    if is_cancel {
                        let Some(pending) = self.pending_confirmation.take() else {
                            return;
                        };
                        if let Some(shown_at) = self.pending_confirmation_shown_at.take() {
                            log_info(&format!(
                                "[nex] uninstall confirm cancelled after {}ms",
                                shown_at.elapsed().as_millis()
                            ));
                        }
                        self.current_results = pending.previous_results;
                        self.selected_index = pending
                            .previous_selected_index
                            .min(self.current_results.len().saturating_sub(1));
                        if self.current_results.is_empty() {
                            set_status_row_overlay_state(
                                &self.overlay,
                                if pending.previous_command_mode {
                                    STATUS_ROW_NO_COMMAND_RESULTS
                                } else {
                                    STATUS_ROW_NO_RESULTS
                                },
                            );
                        } else {
                            let rows = overlay_rows_ext(
                                &self.current_results,
                                pending.previous_command_mode,
                                !pending.previous_command_mode && SHOW_ALL_APPS_ENTRY,
                            );
                            self.current_rows = rows;
                            self.push_current_rows();
                        }
                        self.overlay.set_status_text("");
                        return;
                    }

                    self.pending_confirmation = None;
                }

                let selected_is_uninstall = selected
                    .id
                    .starts_with(crate::uninstall_registry::ACTION_UNINSTALL_PREFIX);

                if selected_is_uninstall {
                    let parsed_query = ParsedQuery::parse(
                        self.overlay.query_text().trim(),
                        self.runtime_config.search_dsl_enabled,
                    );
                    self.pending_confirmation = Some(PendingConfirmation {
                        kind: ConfirmationKind::Uninstall,
                        uninstall_action: Some(selected.clone()),
                        context_uninstall: None,
                        previous_results: self.current_results.clone(),
                        previous_selected_index: self.selected_index,
                        previous_command_mode: parsed_query.command_mode,
                    });
                    self.current_results = uninstall_confirmation_results(selected);
                    self.selected_index = 0;
                    let rows = overlay_rows(&self.current_results, true);
                    self.current_rows = rows;
                    self.push_current_rows();
                    self.overlay.set_status_text("");
                    return;
                }

                // Power actions going through confirmation
                let selected_id = selected.id.as_str();
                if selected_id == crate::action_registry::ACTION_SHUTDOWN_ID
                    || selected_id == crate::action_registry::ACTION_RESTART_ID
                    || selected_id == crate::action_registry::ACTION_SIGN_OUT_ID
                {
                    let kind = match selected_id {
                        crate::action_registry::ACTION_SHUTDOWN_ID => ConfirmationKind::Shutdown,
                        crate::action_registry::ACTION_RESTART_ID => ConfirmationKind::Restart,
                        crate::action_registry::ACTION_SIGN_OUT_ID => ConfirmationKind::SignOut,
                        _ => unreachable!(),
                    };
                    let parsed_query = ParsedQuery::parse(
                        self.overlay.query_text().trim(),
                        self.runtime_config.search_dsl_enabled,
                    );
                    self.pending_confirmation = Some(PendingConfirmation {
                        kind,
                        uninstall_action: None,
                        context_uninstall: None,
                        previous_results: self.current_results.clone(),
                        previous_selected_index: self.selected_index,
                        previous_command_mode: parsed_query.command_mode,
                    });
                    self.current_results = power_confirmation_results(kind);
                    self.selected_index = 0;
                    let rows = overlay_rows(&self.current_results, true);
                    self.current_rows = rows;
                    self.push_current_rows();
                    self.overlay.set_status_text("");
                    return;
                }

                // Lock and Sleep are non-destructive — execute immediately
                if selected_id == crate::action_registry::ACTION_LOCK_ID
                    || selected_id == crate::action_registry::ACTION_SLEEP_ID
                {
                    self.overlay.hide_now();
                    self.overlay_state.on_escape();
                    match execute_action_selection(
                        &self.runtime_config,
                        &self.plugin_registry,
                        selected,
                        &self.overlay,
                    ) {
                        Ok(reset) => {
                            if reset {
                                reset_overlay_session(
                                    &self.overlay,
                                    &mut self.current_results,
                                    &mut self.selected_index,
                                );
                                self.last_query.clear();
                                self.last_sent_generation = 0;
                                self.search_session.clear();
                                self.search_worker.clear_session();
                            }
                        }
                        Err(error) => {
                            self.report_action_failure(&format!("Action failed: {error}"));
                        }
                    }
                    return;
                }

                if selected.id == crate::action_registry::ACTION_CLIPBOARD_HISTORY_ID {
                    // The overlay stays visible showing the bento grid, so
                    // OverlayState must keep tracking it as visible —
                    // flipping it here desyncs Escape/hotkey handling while
                    // the grid is up.
                    match execute_action_selection(
                        &self.runtime_config,
                        &self.plugin_registry,
                        selected,
                        &self.overlay,
                    ) {
                        Ok(reset) => {
                            if reset {
                                self.overlay.set_status_text("");
                                reset_overlay_session(
                                    &self.overlay,
                                    &mut self.current_results,
                                    &mut self.selected_index,
                                );
                                self.last_query.clear();
                                self.last_sent_generation = 0;
                                self.search_session.clear();
                                self.search_worker.clear_session();
                            }
                        }
                        Err(error) => {
                            self.overlay
                                .set_status_text(&format!("Action failed: {error}"));
                        }
                    }
                    return;
                }

                self.overlay.hide_sync();
                self.overlay_state.on_escape();
                // The guard must not live until the end of the match: the
                // failure arm borrows `self` mutably to put the panel back.
                // Launching only reads the service, so a reader is enough —
                // and unlike a write lock it does not queue behind the other
                // readers (the startup store load holds one for the whole load).
                let launch_result = launch_overlay_selection(
                    &*self.service_read_for_action("launch"),
                    &self.runtime_config,
                    &self.plugin_registry,
                    &self.current_results,
                    self.selected_index,
                    self.last_query.as_str(),
                    &self.overlay,
                );
                match launch_result {
                    Ok(reset) => {
                        if reset {
                            self.overlay.set_status_text("");
                            reset_overlay_session(
                                &self.overlay,
                                &mut self.current_results,
                                &mut self.selected_index,
                            );
                            self.pending_confirmation = None;
                            self.last_query.clear();
                            self.last_sent_generation = 0;
                            self.search_session.clear();
                            self.search_worker.clear_session();
                        }
                    }
                    Err(error) => {
                        self.report_action_failure(&format!("Launch error: {error}"));
                    }
                }
            }
            OverlayEvent::LaunchQuickLaunch(path) => {
                if self.overlay.app_library().is_none() {
                    self.launch_quick_launch_item(&path);
                }
            }
            OverlayEvent::SetGpuiResultPin { rows_revision, row_index, query, target, pinned, saved } => {
                // No selection change. Recheck the displayed identity on the
                // worker, because new results may land after the mouse click.
                if !self.overlay.gpui_result_pin_is_current(rows_revision, row_index, &query, &target) {
                    if let Some(reply) = saved {
                        reply.complete(false);
                    }
                    return;
                }
                let result = save_result_pin(&mut self.runtime_config, &target, pinned, |config| {
                    crate::config::save(config).map_err(|error| error.to_string())
                });
                let committed = result.is_ok();
                match result {
                    Ok(false) => {}
                    Ok(true) => {
                        self.note_config_saved();
                        self.load_quick_launch_items_from_config();
                        if self.overlay.query_text().trim().is_empty() {
                            self.show_idle_or_quick_launch();
                        } else {
                            self.overlay.set_status_text_and_refresh(if pinned {
                                "Pinned to Quick Launch"
                            } else {
                                "Unpinned from Quick Launch"
                            });
                        }
                    }
                    Err(error) => {
                        log_warn(&format!("[nex] Quick Launch result pin save failed: {error}"));
                        self.overlay.set_status_text(crate::overlay::model::RESULT_PIN_SAVE_FAILED);
                    }
                }
                if let Some(reply) = saved {
                    reply.complete(committed);
                }
            }
            OverlayEvent::PinApp(title) => {
                self.pin_app_to_quick_launch(&title);
            }
            OverlayEvent::UnpinApp(title) => {
                self.unpin_app_from_quick_launch(&title);
            }
            OverlayEvent::Bookmark(title, url, remove) => {
                self.bookmark_url(&title, &url, remove);
            }
            OverlayEvent::BookmarkIconReady(url, path) => {
                let mut bookmark_updated = false;
                if let Some(bookmark) = self.runtime_config.web_bookmarks.iter_mut().find(|b| b.url == url) {
                    bookmark.icon_path = path;
                    let _ = self.save_config_and_prevent_reload();
                    self.load_quick_launch_items_from_config();
                    bookmark_updated = true;
                }
                if self.current_rows.iter().any(|row| row.url.as_deref() == Some(&url)) {
                    self.push_current_rows();
                }
                if bookmark_updated {
                    self.overlay.set_status_text_and_refresh("Bookmark icon ready");
                }
            }
            OverlayEvent::AddToQuickLaunch(path) => {
                self.add_to_quick_launch(&path);
            }
            OverlayEvent::ManagePackage { request, path, token } => {
                let tx = self.event_tx.clone();
                // An OS inventory check can outlive the menu. Revalidate the
                // still-painted row again on this thread before opening Settings.
                crate::uninstall_registry::context::store::verify_async(path, token.clone(), move |uri| {
                    let _ = tx.send(OverlayEvent::PackageSettingsChecked { request, token, uri });
                });
            }
            OverlayEvent::PackageSettingsChecked { request, token, uri } => {
                if !matches!(self.overlay.resolve_result_action(request), Some(OverlayEvent::ManagePackage { token: current, .. }) if current == token) { return; }
                if let Some(uri) = uri {
                    if let Err(e) = crate::action_executor::launch_open_target(&uri) {
                        self.overlay.set_status_text(&format!("Could not open app settings: {e}"));
                    } else {
                        self.overlay.hide_sync();
                        self.overlay_state.on_escape();
                    }
                } else {
                    self.overlay.set_status_text("This app is no longer available to manage.");
                }
            }
            OverlayEvent::ContextUninstall(origin) => {
                let started = std::time::Instant::now();
                if let Some(item) = origin.confirmation_action() {
                    let parsed_query = ParsedQuery::parse(
                        self.overlay.query_text().trim(),
                        self.runtime_config.search_dsl_enabled,
                    );
                    self.pending_confirmation = Some(PendingConfirmation {
                        kind: ConfirmationKind::Uninstall,
                        uninstall_action: Some(item.clone()),
                        context_uninstall: Some(origin),
                        previous_results: self.current_results.clone(),
                        previous_selected_index: self.selected_index,
                        previous_command_mode: parsed_query.command_mode,
                    });
                    self.current_results = uninstall_confirmation_results(&item);
                    self.selected_index = 0;
                    self.current_rows = overlay_rows(&self.current_results, true);
                    self.push_current_rows();
                    self.overlay.set_status_text("");
                    self.pending_confirmation_shown_at = Some(std::time::Instant::now());
                    log_info(&format!(
                        "[nex] uninstall confirm shown in {}ms",
                        started.elapsed().as_millis()
                    ));
                } else {
                    self.overlay.set_status_text("This app no longer has a verified uninstaller.");
                }
            }
            OverlayEvent::ContextAction(action, title, path) => {
                self.handle_context_action(&action, &title, &path);
            }
            _ => {} // MoveSelection is handled locally by JS; other variants are forward-compat
        }
    }
}

/// Nearest-rank percentile of an ascending slice of microseconds.
fn percentile_us(sorted: &[u32], percentile: usize) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    // ceil(percentile/100 * len), clamped into the slice; rank 1 is the
    // smallest sample, not index 0 of a zero-based ranking.
    let rank = (percentile * sorted.len()).div_ceil(100);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

/// Fixed cost belongs on the tick, not on every event: the typing path and the
/// hidden 250 ms tick were both paying for a config poll, its clones and a
/// write-locked sync that had nothing to do (CIQ-257).
///
/// `Tick` drives the steady state — the config watcher sends one when the file
/// changes. The rest are the events that mutate config in-process, so the sync
/// lands immediately instead of on the next tick.
fn wants_housekeeping(event: &OverlayEvent) -> bool {
    matches!(
        event,
        OverlayEvent::Tick
            | OverlayEvent::SetGpuiResultPin { .. }
            | OverlayEvent::PinApp(_)
            | OverlayEvent::UnpinApp(_)
            | OverlayEvent::AddToQuickLaunch(_)
            | OverlayEvent::Bookmark(..)
            | OverlayEvent::BookmarkIconReady(..)
            | OverlayEvent::TrayToggleGameMode
            | OverlayEvent::SaveSettings(_)
    )
}

/// Bring the panel back so a failure it has to report is on screen, and keep
/// `OverlayState` in step with the window that is now visible. Free function
/// so the re-show contract is testable without a whole `RuntimeWorker`.
#[cfg(target_os = "windows")]
fn report_failed_action(
    overlay: &NativeOverlayShell,
    overlay_state: &mut OverlayState,
    message: &str,
) {
    overlay.show_and_focus();
    overlay_state.set_visible(true);
    overlay.set_status_text(message);
}

#[cfg(target_os = "windows")]
fn reset_overlay_session(
    overlay: &NativeOverlayShell,
    current_results: &mut Vec<crate::model::SearchItem>,
    selected_index: &mut usize,
) {
    overlay.clear_query_text();
    current_results.clear();
    *selected_index = 0;
    set_idle_overlay_state(overlay);
}

#[cfg(target_os = "windows")]
fn apply_query_change(
    query: String,
    overlay: &NativeOverlayShell,
    search_worker: &SearchWorker,
    runtime_config: &Config,
    config_generation: u64,
    max_results: usize,
    pending_confirmation: &mut Option<PendingConfirmation>,
    current_results: &mut Vec<crate::model::SearchItem>,
    selected_index: &mut usize,
    last_query: &mut String,
    last_query_revision: &mut QueryRevision,
    last_sent_generation: &mut u64,
) {
    // The renderer publishes edits before the worker drains QueryChanged.
    // Accept only a request for the still-live input and carry its identity
    // all the way back from the search worker, including coalesced requests.
    let Some(mut source) = overlay.query_revision_for(&query) else {
        return;
    };
    *pending_confirmation = None;
    let mut query = query;
    if let Some(expanded) = maybe_expand_uninstall_quick_shortcut(&query, last_query.as_str()) {
        let Some(expanded_source) = overlay.replace_query_if_current(source, &expanded) else {
            return;
        };
        source = expanded_source;
        query = expanded;
    }

    let trimmed = query.trim();
    if trimmed.is_empty() {
        current_results.clear();
        *selected_index = 0;
        last_query.clear();
        *last_sent_generation = last_sent_generation.wrapping_add(1);
        *pending_confirmation = None;
        overlay.set_completion_for(source, None);
        set_idle_overlay_state(overlay);
        return;
    }

    // Calculator mode: evaluate expression inline, no search worker dispatch
    if let Some(expr) = trimmed.strip_prefix('=') {
        let expr = expr.trim();
        if !expr.is_empty() {
            *last_query = trimmed.to_string();
            *last_sent_generation = last_sent_generation.wrapping_add(1);
            let row = match crate::calculator::evaluate(expr) {
                Ok(value) => {
                    let display = format_result(value);
                    OverlayRow {
                        role: OverlayRowRole::Calculator,
                        result_index: Some(0),
                        kind: "calculator".into(),
                        title: format!("= {expr}"),
                        path: display,
                        url: None,
                        icon_path: String::new(),
                        clipboard_thumbnail: None,
                        clipboard_preview: None,
                        tile_size: None,
                        command_kind: String::new(),
                        launch_count: 0,
                        last_launched_at: 0,
                    }
                }
                Err(error) => {
                    OverlayRow {
                        role: OverlayRowRole::Status,
                        result_index: None,
                        kind: String::new(),
                        title: format!("{error}"),
                        path: String::new(),
                        url: None,
                        icon_path: String::new(),
                        clipboard_thumbnail: None,
                        command_kind: String::new(),
                        launch_count: 0,
                        last_launched_at: 0,
                        clipboard_preview: None,
                        tile_size: None,
                    }
                }
            };
            if overlay.set_results(&[row], 0, source) {
                current_results.clear();
                *selected_index = 0;
                overlay.set_completion_for(source, None);
            }
        }
        return;
    }

    if trimmed == last_query && source == *last_query_revision {
        return;
    }
    *last_query_revision = source;
    *last_query = trimmed.to_string();
    let parsed_query = ParsedQuery::parse(trimmed, runtime_config.search_dsl_enabled);
    let query_result_limit = result_limit_for_query(max_results, &parsed_query);

    let generation = search_worker.send_request(config_generation, source, parsed_query, query_result_limit);
    *last_sent_generation = generation;
}

#[cfg(target_os = "windows")]
const SEARCH_BUSY_STATUS: &str = "Indexing is busy - showing previous results";

#[cfg(target_os = "windows")]
fn apply_search_results(
    search_worker: &SearchWorker,
    overlay: &NativeOverlayShell,
    runtime_config: &Config,
    background_index_refresh: &BackgroundIndexRefresh,
    suppressed_uninstall_titles: &[String],
    current_results: &mut Vec<crate::model::SearchItem>,
    current_rows: &mut Vec<crate::overlay::OverlayRow>,
    current_rows_source: &mut QueryRevision,
    selected_index: &mut usize,
    last_sent_generation: u64,
    last_applied_generation: &mut u64,
    config_generation: u64,
    apps_expanded_query: Option<&str>,
) {
    let Some(result) = search_worker.try_recv() else {
        return;
    };

    if result.generation < last_sent_generation {
        return;
    }
    if result.config_generation != config_generation {
        return;
    }

    let (query, live_source) = overlay.query_snapshot();
    if result.query_revision != live_source {
        return;
    }
    let source = result.query_revision;
    let command_mode = result.command_mode;
    let explicit_mode = ParsedQuery::parse(
        query.trim(),
        runtime_config.search_dsl_enabled,
    )
    .mode_override
    .is_some();

    if let Some(error) = result.error {
        overlay.set_completion_for(source, None);
        // Keep the last list instead of blanking the overlay mid-typing; the
        // next keystroke or item-set change re-runs the query.
        if !current_results.is_empty() {
            log_warn(&format!(
                "[nex] search_error_kept_previous_results error={error}"
            ));
            overlay.set_status_text(SEARCH_BUSY_STATUS);
            *last_applied_generation = result.generation;
            return;
        }
        if !overlay.set_results(&[], 0, source) {
            return;
        }
        current_results.clear();
        current_rows.clear();
        *current_rows_source = source;
        *selected_index = 0;
        overlay.set_status_text(&format!("Search error: {error}"));
        *last_applied_generation = result.generation;
        return;
    }

    overlay.clear_status_text_if(SEARCH_BUSY_STATUS);

    let mut results = result.results;
    crate::runtime_overlay_rows::dedupe_overlay_results(&mut results);
    if !suppressed_uninstall_titles.is_empty() {
        filter_suppressed_uninstall_results(&mut results, suppressed_uninstall_titles);
    }

    // Generation guard against stale empty flashes: an older empty result
    // must never clear a newer non-empty list while keystrokes are in
    // flight — the newer generation's results are queued or computing.
    // (The `< last_sent_generation` check above already drops results older
    // than the last request; this covers equal-generation replays where an
    // empty redelivery would clobber an applied non-empty set.)
    if results.is_empty()
        && !current_results.is_empty()
        && result.generation <= *last_applied_generation
    {
        return;
    }

    // Do not change the backing index map until the shim has accepted the
    // prepared rows. If input changes during preparation, the WebView must
    // keep dispatching against the same list it was showing, too.
    let show_all_apps = !results.is_empty()
        && !command_mode && !explicit_mode && !query.trim().is_empty() && SHOW_ALL_APPS_ENTRY;
    let status = if results.is_empty() {
        let indexing = !background_index_refresh.completed.load(std::sync::atomic::Ordering::Acquire);
        if indexing && background_index_refresh.initial_cache_empty && !command_mode {
            Some("Indexing, please wait...")
        } else if command_mode {
            Some(STATUS_ROW_NO_COMMAND_RESULTS)
        } else if apps_expanded_query.is_some() {
            // Keep the published expansion rather than collapse to a web row.
            return;
        } else if let Some(web) = crate::action_registry::dynamic_provider_web_search_action(
            query.trim(), runtime_config,
        ) {
            results.push(web);
            None
        } else {
            Some(STATUS_ROW_NO_RESULTS)
        }
    } else if apps_expanded_query == Some(query.trim()) {
        // The expansion publishes its own pages. An intermediate reply must
        // neither shrink the window nor replace its backing index map.
        return;
    } else {
        None
    };

    if let Some(message) = status {
        if !set_status_row_overlay_state_for_query(overlay, message, source) {
            return;
        }
        current_rows.clear();
    } else {
        let rows = overlay_rows_ext(&results, command_mode, show_all_apps);
        if !overlay.set_results(&rows, 0, source) {
            return;
        }
        *current_rows = rows;
    }
    *current_rows_source = source;
    *current_results = results;
    *selected_index = 0;

    // Only fixed command titles may extend a command. Dynamic action rows
    // (uninstall, web search, etc.) must never suggest generated arguments.
    let typed = query.trim();
    let completion = if command_mode {
        current_results
            .iter()
            .filter(|row| is_fixed_command_action(row))
            .map(|row| row.title.trim())
            .find(|title| command_completion_suffix(typed, title).is_some())
    } else {
        None
    };
    const MODES: &[&str] = &["apps", "files", "folders", "all", "actions", "clipboard"];
    let mode_completion = if runtime_config.search_dsl_enabled && typed.starts_with('@') {
        MODES
            .iter()
            .copied()
            .find(|mode| command_completion_suffix(typed, mode).is_some())
    } else {
        None
    };
    overlay.set_completion_for(source, completion.or(mode_completion));
    *last_applied_generation = result.generation;
    // Trace only accepted replies, never stale searches or user-provided text.
    if let Some(timing) = result.timing {
        log_info(&timing.published_line(result.generation, Instant::now()));
    }
}

/// True when a result is a concrete named command (built-in action or
/// plugin action) as opposed to a dynamic entry (web search, create
/// file/folder, open URL, uninstall) whose title depends on the query.
fn is_fixed_command_action(item: &crate::model::SearchItem) -> bool {
    if !item.kind.eq_ignore_ascii_case("action") {
        return false;
    }
    if item.id.starts_with("__nex_") {
        return !item.id.contains(':');
    }
    true // plugin actions carry a fixed title from their manifest
}

#[cfg(target_os = "windows")]
fn format_result(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value.is_sign_positive() {
            "∞".into()
        } else {
            "-∞".into()
        }
    } else if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else if value.abs() > 1e10 || value.abs() < 1e-4 {
        format!("{:.6e}", value)
    } else {
        let s = format!("{:.10}", value);
        let trimmed = s.trim_end_matches('0');
        if trimmed.ends_with('.') {
            format!("{}.0", &trimmed[..trimmed.len() - 1])
        } else {
            trimmed.to_string()
        }
    }
}

#[cfg(target_os = "windows")]
fn copy_to_clipboard(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let len_bytes = (wide.len() * 2) as u32;
    unsafe {
        let hglob = windows_sys::Win32::System::Memory::GlobalAlloc(
            windows_sys::Win32::System::Memory::GMEM_MOVEABLE,
            (len_bytes + 2) as usize,
        );
        if hglob.is_null() {
            return false;
        }
        let lock = windows_sys::Win32::System::Memory::GlobalLock(hglob);
        if lock.is_null() {
            windows_sys::Win32::Foundation::GlobalFree(hglob);
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), lock as *mut u16, wide.len());
        windows_sys::Win32::System::Memory::GlobalUnlock(hglob);
        let opened = windows_sys::Win32::System::DataExchange::OpenClipboard(std::ptr::null_mut());
        if opened == 0 {
            windows_sys::Win32::Foundation::GlobalFree(hglob);
            return false;
        }
        windows_sys::Win32::System::DataExchange::EmptyClipboard();
        let result = windows_sys::Win32::System::DataExchange::SetClipboardData(
            13, // CF_UNICODETEXT
            hglob,
        );
        windows_sys::Win32::System::DataExchange::CloseClipboard();
        if result.is_null() {
            windows_sys::Win32::Foundation::GlobalFree(hglob);
            return false;
        }
    }
    true
}

/// True when a pin payload is a launch target (path / AUMID) rather than a
/// bare title. The pin icon sends the row's path whenever it has one, so a
/// title lookup on it can never match.
fn looks_like_pin_path(value: &str) -> bool {
    value.contains('\\')
        || value.as_bytes().get(1) == Some(&b':')
        || value.to_ascii_lowercase().ends_with(".exe")
}

/// Save the exact target before publishing either the pin or its bookmark.
/// A failed write leaves the live configuration and result indicator unchanged.
#[cfg(target_os = "windows")]
fn save_result_pin(
    config: &mut Config,
    target: &str,
    pinned: bool,
    persist: impl FnOnce(&Config) -> Result<(), String>,
) -> Result<bool, String> {
    use crate::overlay::model::{is_web_pin_target, quick_launch_pin_key};
    let key = quick_launch_pin_key(target);
    let already_pinned = config.quick_launch.pinned.iter().any(|path| quick_launch_pin_key(path) == key);
    if already_pinned == pinned {
        return Ok(false);
    }
    let mut next = config.clone();
    if pinned {
        if is_web_pin_target(target) {
            let url = crate::config::normalize_bookmark_url(target)
                .map_err(|error| error.to_string())?;
            if !next.web_bookmarks.iter().any(|bookmark| bookmark.url == url) {
                let title = crate::bookmarks::display_title(&url);
                let mut bookmark = crate::config::WebBookmark::new(title, &url)?;
                bookmark.icon_path = crate::bookmarks::favicon_cache_path(&url)
                    .to_string_lossy().into_owned();
                next.web_bookmarks.push(bookmark);
            }
            next.quick_launch.pinned.push(url);
        } else {
            next.quick_launch.pinned.push(target.trim().to_owned());
        }
    } else {
        next.quick_launch.pinned.retain(|path| quick_launch_pin_key(path) != key);
        if is_web_pin_target(target) {
            next.web_bookmarks.retain(|bookmark| quick_launch_pin_key(&bookmark.url) != key);
        }
    }
    persist(&next)?;
    *config = next;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_result_pin_write_failure_keeps_pins_and_bookmarks_unchanged() {
        let mut config = Config::default();
        config.quick_launch.pinned.clear();
        config.web_bookmarks.clear();
        let url = "https://example.org/";
        let empty = config.clone();
        let failure = save_result_pin(&mut config, url, true, |pending| {
            assert_eq!(pending.quick_launch.pinned, [url]);
            assert_eq!(pending.web_bookmarks.len(), 1);
            Err("simulated write failure".into())
        });
        assert!(failure.is_err());
        assert_eq!(config, empty);

        assert_eq!(save_result_pin(&mut config, url, true, |_| Ok(())), Ok(true));
        let pinned = config.clone();
        let failure = save_result_pin(&mut config, url, false, |pending| {
            assert!(pending.quick_launch.pinned.is_empty());
            assert!(pending.web_bookmarks.is_empty());
            Err("simulated write failure".into())
        });
        assert!(failure.is_err());
        assert_eq!(config, pinned);
        assert_eq!(save_result_pin(&mut config, url, true, |_| panic!("no-op wrote config")), Ok(false));
        assert_eq!(save_result_pin(&mut config, url, false, |_| Ok(())), Ok(true));
        assert_eq!(config, empty);
    }

    #[test]
    fn native_result_pin_matches_paths_without_touching_other_apps() {
        let mut config = Config::default();
        config.quick_launch.pinned = vec!["C:/Tools/One.exe".into(), "C:/Tools/Two.exe".into()];
        assert_eq!(
            save_result_pin(&mut config, r"c:\tools\one.exe", false, |_| Ok(())),
            Ok(true),
        );
        assert_eq!(config.quick_launch.pinned, ["C:/Tools/Two.exe"]);
    }

    /// Fixed cost belongs on the tick. Putting it back on the per-event path is
    /// what CIQ-257 was about, so the split is asserted rather than described.
    #[test]
    fn housekeeping_stays_off_the_typing_path() {
        // The 250 ms tick is the steady state, and these mutate config in-process.
        assert!(wants_housekeeping(&OverlayEvent::Tick));
        assert!(wants_housekeeping(&OverlayEvent::PinApp("Code".into())));
        assert!(wants_housekeeping(&OverlayEvent::UnpinApp("Code".into())));
        assert!(wants_housekeeping(&OverlayEvent::AddToQuickLaunch(
            "C:\\Code.exe".into()
        )));
        assert!(wants_housekeeping(&OverlayEvent::Bookmark(
            "t".into(),
            "https://example.com".into(),
            false
        )));
        assert!(wants_housekeeping(&OverlayEvent::TrayToggleGameMode));
        assert!(wants_housekeeping(&OverlayEvent::SaveSettings("{}".into())));

        // Typing, results and presses must not pay for it.
        assert!(!wants_housekeeping(&OverlayEvent::QueryChanged("ner".into())));
        assert!(!wants_housekeeping(&OverlayEvent::SearchResultsReady));
        assert!(!wants_housekeeping(&OverlayEvent::MoveSelection(1)));
        assert!(!wants_housekeeping(&OverlayEvent::Submit));
        assert!(!wants_housekeeping(&OverlayEvent::hotkey(0)));
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        let sorted = [1u32, 2, 3, 4, 100];
        assert_eq!(percentile_us(&sorted, 50), 3);
        assert_eq!(percentile_us(&sorted, 99), 100);
        assert_eq!(percentile_us(&sorted, 1), 1);
        assert_eq!(percentile_us(&[], 50), 0);
    }

    /// A launch hides the panel first, so the status line a failure writes has
    /// to be on a panel that comes back. Otherwise the user sees the panel
    /// vanish and nothing open (CIQ-256).
    #[test]
    fn a_failed_launch_brings_the_panel_back_with_the_message() {
        let overlay = crate::overlay::shim::NativeOverlayShell::create()
            .expect("overlay shell should construct in tests");
        // The shape the launch paths leave behind: hidden, and the runtime's
        // own visibility flag flipped by `on_escape()`.
        let mut overlay_state = OverlayState::default();
        overlay_state.set_visible(true);
        assert!(overlay_state.on_escape());
        overlay.hide();
        assert!(!overlay.is_visible());

        report_failed_action(&overlay, &mut overlay_state, "Launch error: gone");

        assert!(overlay.is_visible(), "the panel must come back to report it");
        assert_eq!(overlay.status_text(), "Launch error: gone");
        assert!(
            overlay_state.is_visible(),
            "OverlayState must track the window that is now on screen"
        );
    }

    /// A pin outlives the program it points at, because nothing reconciles
    /// `config.toml` against the filesystem. Rendering it would produce a row
    /// that launches nothing and reports nothing, so it is hidden instead - and
    /// the entry stays in config, because a path on a removed drive comes back.
    #[test]
    fn a_pin_whose_target_is_gone_is_not_rendered() {
        let dir = std::env::temp_dir().join("nex-pin-resolve-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("live.exe");
        std::fs::write(&live, b"x").unwrap();

        let pins = vec![
            live.to_string_lossy().to_string(),
            dir.join("gone.exe").to_string_lossy().to_string(),
            "https://linear.app/".to_string(),
        ];
        let kept = pins_that_still_resolve(&pins);

        assert_eq!(kept.len(), 2, "a dead path must not survive: {kept:?}");
        assert!(kept.iter().any(|p| p.ends_with("live.exe")));
        assert!(kept.iter().any(|p| p == "https://linear.app/"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_payload_paths_are_not_titles() {
        // Pin icon posts the row's path when it has one.
        assert!(looks_like_pin_path(r"shell:AppsFolder\Raycast.Raycast_qypenmj9wpt2a!Raycast"));
        assert!(looks_like_pin_path(r"C:\Riot Games\Riot Client\RiotClientServices.exe"));
        assert!(looks_like_pin_path(r"\\?\C:\Tools\app.exe"));
        assert!(looks_like_pin_path("notepad.exe"));
        // Bare titles and URLs still take the lookup / bookmark path.
        assert!(!looks_like_pin_path("Raycast"));
        assert!(!looks_like_pin_path("https://nexapp.live"));
    }

    fn sample_items() -> Vec<crate::overlay::model::QuickLaunchItem> {
        vec![crate::overlay::model::QuickLaunchItem {
            kind: "app".into(),
            title: "Demo".into(),
            path: "C:\\Demo\\app.exe".into(),
            subtitle: "sub".into(),
            icon_path: String::new(),
            is_pinned: true,
        }]
    }

    #[test]
    fn ql_snapshot_round_trips() {
        let dir = std::env::temp_dir().join(format!("nex-ql-test-{}", std::process::id()));
        let path = dir.join("ql-snapshot.json");
        RuntimeWorker::save_ql_snapshot_to(&path, &sample_items());
        assert_eq!(RuntimeWorker::load_ql_snapshot_from(&path), sample_items());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ql_snapshot_missing_or_corrupt_is_empty() {
        let dir = std::env::temp_dir().join(format!("nex-ql-test-missing-{}", std::process::id()));
        assert!(RuntimeWorker::load_ql_snapshot_from(&dir.join("nope.json")).is_empty());
        let bad = dir.join("bad.json");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&bad, "{not json");
        assert!(RuntimeWorker::load_ql_snapshot_from(&bad).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
