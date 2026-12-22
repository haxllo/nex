//! Overlay data types shared by host, shim, and the runtime.
//!
//! `ShimState` is the framework-agnostic snapshot of overlay state
//! that the WebView host reads to build the JSON snapshot pushed to
//! the web UI. The IPC handler writes back the live `query`/`selected`
//! values so the runtime's getters stay correct.

/// The fallback keeps its plain mutex. The native build additionally exposes
/// frame-coalesced invalidation on mutable access, not a second state store.
#[cfg(feature = "gpui-panel")]
pub(crate) type SharedState = std::sync::Mutex<super::state_bridge::Published<ShimState>>;
#[cfg(not(feature = "gpui-panel"))]
pub(crate) type SharedState = std::sync::Mutex<ShimState>;

/// One row in the visible result list. Mirrors the legacy
/// `OverlayRow` so `runtime_overlay_rows` can build it without
/// changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayRow {
    pub role: OverlayRowRole,
    pub result_index: Option<usize>,
    pub kind: String,
    pub title: String,
    pub path: String,
    /// Canonical website URL, retained when `path` is used as display text.
    pub url: Option<String>,
    pub icon_path: String,
    /// PNG bytes for GPUI, lazily encoded and cached only if WebView asks.
    pub clipboard_thumbnail: Option<std::sync::Arc<ClipboardThumbnail>>,
    /// An opaque host-issued image locator. Never serialized to the WebView.
    pub clipboard_preview: Option<crate::clipboard_history::PreviewSource>,
    /// Tile size for bento grid layout.
    pub tile_size: Option<TileSize>,
    /// Stable glyph key for command rows ("" when the row already has an
    /// icon path or is not a command). Derived from the action id prefix
    /// in `result_row`; the page maps it to an inline SVG icon.
    pub command_kind: String,
    /// Launch stats for the detail pane ("Launched N times · 2h ago").
    /// Zero when the row carries no usage history.
    pub launch_count: u32,
    pub last_launched_at: i64,
}

#[derive(Debug)]
pub struct ClipboardThumbnail {
    pub(crate) png: std::sync::Arc<[u8]>,
    web_uri: std::sync::OnceLock<String>,
}

impl ClipboardThumbnail {
    pub(crate) fn new(png: Vec<u8>) -> Self {
        Self { png: png.into(), web_uri: Default::default() }
    }

    pub(super) fn web_uri(&self) -> &str {
        self.web_uri.get_or_init(|| super::icons::data_uri(&self.png))
    }
}

impl PartialEq for ClipboardThumbnail {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.png, &other.png) || self.png == other.png
    }
}
impl Eq for ClipboardThumbnail {}

pub(crate) const RESULT_PIN_SAVE_FAILED: &str = "Couldn’t save the pin change. Try again.";

/// Compare pins by index identity, not display title or resolved launch path.
pub(crate) fn quick_launch_pin_key(target: &str) -> String {
    let target = target.trim();
    if is_web_pin_target(target)
        && let Ok(url) = crate::config::normalize_bookmark_url(target)
    {
        return url.to_ascii_lowercase();
    }
    target.replace('/', "\\").to_ascii_lowercase()
}

pub(crate) fn is_web_pin_target(target: &str) -> bool {
    target
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || target
            .as_bytes()
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
}

/// Tile sizes for the clipboard history bento grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileSize {
    Small,
    Medium,
    Large,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayRowRole {
    Item,
    Header,
    TopHit,
    Status,
    Calculator,
    QuickLaunch,
    ShowAllApps,
    /// Clipboard history bento grid item.
    ClipboardHistory,
}

/// A one-shot acknowledgement for a single optimistic pin request.
#[derive(Debug, Clone)]
pub struct PinSaveReply(pub(crate) crossbeam_channel::Sender<bool>);

impl PartialEq for PinSaveReply {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl Eq for PinSaveReply {}

impl PinSaveReply {
    pub(crate) fn complete(self, saved: bool) {
        let _ = self.0.try_send(saved);
    }
}

/// A launcher entry point can opt into a directional reveal; ordinary
/// hotkeys, tray/menu entries and in-session changes never do.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LauncherEntry {
    #[default]
    Direct,
    DockAllApps,
    AppBarSearch,
}

/// Events the runtime callback receives on the worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayEvent {
    Hotkey { id: i32, enqueued_at: std::time::Instant, entry: LauncherEntry },
    QueryChanged(String),
    OpenAppLibrary,
    OpenAppLibraryFromDock,
    AppLibraryReady,
    AppLibraryPage { revision: u64, forward: bool },
    MoveSelection(i32),
    /// Return from this particular clipboard grid, never from a later show/query.
    ClipboardBack { show: u64, rows_revision: u64, query: std::sync::Arc<str> },
    Submit,
    /// A GPUI action is tied to the exact list and query it was rendered from.
    SubmitGpui {
        rows_revision: u64,
        row_index: usize,
        query: std::sync::Arc<str>,
    },
    /// Set the visible result's pin state, only while the snapshot is current.
    SetGpuiResultPin {
        rows_revision: u64,
        row_index: usize,
        query: std::sync::Arc<str>,
        target: std::sync::Arc<str>,
        pinned: bool,
        saved: Option<PinSaveReply>,
    },
    Escape,
    /// Genuine mouse click outside the overlay rect. Unlike keyboard
    /// Escape it bypasses the picker-ignore and settle delays: a click
    /// is never a focus flap.
    OutsideClick,
    ExternalShow,
    ExternalQuit,
    TrayToggleGameMode,
    /// Turn the dock's pointer auto-hide on or off from the bar.
    SetDockAutoHide(bool),
    RestoreWindowsTaskbar,
    YieldDockTaskbar,
    #[cfg(feature = "gpui-panel")]
    NativeLauncherUnavailable,
    #[cfg(feature = "gpui-panel")]
    NativeForegroundLost(u64),
    TrayCheckForUpdates,
    /// Status text result from a background updater run (shown in overlay).
    UpdateStatus(String),
    TrayLock,
    TraySleep,
    TrayShutdown,
    TrayRestart,
    TraySignOut,
    /// Shutdown requested from the power menu after in-overlay confirmation.
    PowerMenuShutdown,
    /// Restart requested from the power menu after in-overlay confirmation.
    PowerMenuRestart,
    /// Request a transition, never an already-confirmed native command.
    GpuiPower(super::power_menu::Snapshot, super::power_menu::Intent),
    /// Refocus the overlay search input without showing/reshowing the overlay.
    FocusSearchInput,
    SearchResultsReady,
    /// A dock inventory worker has a result. Data stays off the event/log path.
    DockScanReady,
    /// Deliver the remainder of the Show-all-apps index after the first
    /// page has painted (self-scheduled by the runtime worker).
    ShowAllAppsFillRest,
    /// Pin an app to Quick Launch by title.
    PinApp(String),
    /// Unpin an app from Quick Launch by title.
    UnpinApp(String),
    /// Launch a Quick Launch item clicked in the compact search bar.
    LaunchQuickLaunch(String),
    Bookmark(String, String, bool),
    BookmarkIconReady(String, String),
    /// Add an app to Quick Launch by path.
    AddToQuickLaunch(String),
    /// Menu choice for a specific painted row; resolved by the runtime.
    ResultAction(super::result_context::ResultActionRequest),
    /// Resolved shell action, or an attachment open request.
    ContextAction(String, String, String),
    /// Uninstaller identity is resolved by the host, never supplied through IPC.
    ContextUninstall(crate::uninstall_registry::context::ContextUninstall),
    ManagePackage { request: super::result_context::ResultActionRequest, path: String, token: std::sync::Arc<str> },
    PackageSettingsChecked { request: super::result_context::ResultActionRequest, token: std::sync::Arc<str>, uri: Option<String> },
    /// Periodic 250ms heartbeat to drive config reload and dead-listener
    /// recovery even when no user events are arriving.
    Tick,
    /// Open the settings window.
    OpenSettings,
    /// Settings window construction and showing have finished.
    SettingsOpened,
    /// Settings page requested a save; payload is the raw cfg JSON.
    SaveSettings(String),
    /// The settings window was closed (hidden) or could not open.
    SettingsClosed,
    /// Check for updates (triggered from update notice button).
    CheckUpdates,
    /// Open the What's New view (update notice button, post-update once).
    WhatsNew,
    /// Fetched What's New content JSON for the page.
    WhatsNewReady(String),
    /// The notes page was on screen; the running version is now read.
    WhatsNewSeen,
    /// Native acknowledgements identify the version whose page actually painted.
    GpuiWhatsNewSeen(String),
    /// The page asked for the release it is describing. Opened in the
    /// default browser; the URL is built here, not in the page, so the page
    /// does not need to know where the source lives.
    WhatsNewRelease,
    /// Chat provider settings were requested or saved.
    ChatState,
    ChatConfigure(String),
    ChatFetchModels(String),
    /// Send a user turn to the selected provider.
    ChatSend(String),
    ChatConnect(String),
    ChatDisconnect,
    ChatCancel(String),
    /// The user's answer to a suspended chat action:
    /// (request_id, accepted, cover the rest of this turn).
    ChatConfirmAction(String, bool, bool),
    /// Open a URL in the default browser (chat links; http/https only).
    OpenExternal(String),
    /// Media transport controls from the media widget.
    MediaToggle,
    /// Native transport is bound to the session the user saw, not a later fallback.
    #[cfg(all(target_os = "windows", feature = "gpui-panel"))]
    MediaTransportFor(String, crate::media::Transport),
    MediaNext,
    MediaPrev,
    /// The media view was opened — push a fresh now-playing snapshot.
    MediaRefresh,
    /// Seek the current track to a position in milliseconds.
    MediaSeek(u64),
    /// Set master output volume in whole percent (0–100).
    MediaVolume(u8),
    /// Flip master mute.
    MediaMute,
    /// Pin the switcher to one app's session (raw app id; empty = auto).
    MediaSession(String),
    /// Update availability status from background check, with the
    /// detected version when the script reports one.
    UpdateAvailable {
        available: bool,
        latest: Option<String>,
    },
}

impl OverlayEvent {
    /// Timestamp an accepted detection, not key repeat, key-down or paint.
    pub(crate) fn hotkey(id: i32) -> Self {
        Self::Hotkey { id, enqueued_at: std::time::Instant::now(), entry: LauncherEntry::Direct }
    }

    pub(crate) fn appbar_search() -> Self {
        Self::Hotkey { id: 0, enqueued_at: std::time::Instant::now(), entry: LauncherEntry::AppBarSearch }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Theme {
    Dark,
    Light,
}

/// A single item in the Quick Launch section.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuickLaunchItem {
    pub kind: String,
    pub title: String,
    pub path: String,
    pub subtitle: String,
    pub icon_path: String,
    pub is_pinned: bool,
}

/// The shared, framework-agnostic snapshot of overlay state. The
/// [`crate::overlay::shim::NativeOverlayShell`] owns this behind an
/// `Arc<Mutex<>>`; the WebView host (`crate::overlay::host`) reads it
/// to build the JSON snapshot pushed to the web UI, and the IPC
/// handler writes back the live `query`/`selected` values so the
/// runtime's getters stay correct.
#[derive(Debug, Clone)]
pub struct ShimState {
    pub query: String,
    pub status_text: String,
    pub placeholder_hint: Option<String>,
    pub hotkey_hint: String,
    pub hotkey_issue_active: bool,
    pub game_mode_enabled: bool,
    pub grid_view: bool,
    pub(crate) app_library: Option<AppPage>,
    pub theme: Theme,
    /// System accent color as `#RRGGBB` (from DWM AccentColor), if readable.
    pub accent_color: Option<String>,
    pub rows: Vec<OverlayRow>,
    pub rows_revision: u64,
    pub(crate) query_revision: QueryRevision,
    pub(crate) rows_query_revision: QueryRevision,
    /// Quick Launch generation used by the displayed feed rows.
    pub(crate) rows_quick_launch_revision: u64,
    pub selected: usize,
    pub visible: bool,
    pub has_focus: bool,
    pub hwnd: isize,
    pub chat_file_picker_open: bool,
    /// A chat action is waiting for the user to allow or cancel it.
    ///
    /// While true the overlay must not hide on focus loss: the user has to be
    /// able to see and answer the card. Losing focus to another app otherwise
    /// dismisses the only surface that can approve the action.
    pub chat_action_pending: bool,
    pub chat_file_picker_pending: bool,
    pub idle_cache_trim_ms: u32,
    pub active_memory_target_mb: u16,
    pub ui_warm_release_ms: u32,
    /// Quick Launch items for the idle state and compact search bar.
    pub quick_launch_items: Vec<QuickLaunchItem>,
    pub quick_launch_revision: u64,
    /// Compact search-bar presentation is active.
    pub compact_view: bool,
    /// Whether Quick Launch is visible (query is empty).
    pub quick_launch_visible: bool,
    /// Whether the bento grid view is active (clipboard history).
    pub bento_view: bool,
    pub(crate) clipboard_return: Option<std::sync::Arc<ClipboardReturn>>,
    /// Full completion title for the current query revision only. Replaced
    /// under the query lock and cleared when that revision changes.
    pub(crate) completion: Option<String>,
    /// Whether a new update is available. When true, show update notification.
    pub update_available: bool,
    /// Native glass layer active below the page: the page drops its own
    /// painted backgrounds so live pixels show through (spike).
    pub glass_native: bool,
    /// The renderer has presented a frame the layer can show. Until it
    /// has, the page keeps its opaque surface: transparency over a glass
    /// layer with nothing in it is a see-through panel, and a renderer
    /// that never comes up would leave the panel invisible.
    pub glass_frame_ready: bool,
    /// The native glass frame missed this show's reveal deadline. Keep the
    /// panel on its opaque fallback until the next show rather than flashing
    /// from the fallback to glass later in the same reveal.
    pub glass_show_fallback: bool,
    /// Monotonic show identifier echoed by the page's painted acknowledgement
    /// so a delayed acknowledgement from an older show cannot reveal this one.
    pub show_id: u64,
    pub(crate) native_foreground_show: Option<u64>,
    pub(crate) power_menu: super::power_menu::Snapshot,
    /// Whether the cursor is inside the panel at show. The page keeps the
    /// pointer position from the previous session to keep the selection
    /// under a stationary mouse; if the pointer is elsewhere, remembering
    /// it would re-select a row nobody is pointing at.
    pub pointer_over_panel: bool,
    /// The glass material is currently a light surface, so the page uses
    /// the light palette with dark text (vibrancy: the material follows
    /// the backdrop, and the text follows the material).
    pub glass_light: bool,
    /// Adaptive text ink for the current glass surface (0-100). The page
    /// mixes the text tokens toward pure white/black by this much.
    pub glass_ink: u8,
    /// Post-update version with unseen notes. When set, the update notice
    /// opens the What's New view instead of running an update check.
    pub whats_new_pending: Option<String>,
    /// Panel background mode: live glass, or an opaque black/white
    /// panel (glass layer parked, page paints solid).
    pub panel_background: crate::config::PanelBackground,
    /// First-show content still incoming (Quick Launch deferred by a busy
    /// indexer). The page holds its instant idle reveal and waits for the
    /// rows instead of flashing input-first then popping rows in.
    pub content_pending: bool,
}

/// The exact surface which opened history (including Quick Launch). Keeping
/// the immutable rows shared makes host snapshot clones cheap.
#[derive(Debug, Clone)]
pub(crate) struct ClipboardReturn {
    rows: Vec<OverlayRow>,
    selected: usize,
    quick_launch_revision: u64,
    completion: Option<String>,
}

/// A search input generation, distinct from both worker and rendered-list revisions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueryRevision(u64);

/// Data needed to dispatch the acknowledged GPUI row without consulting a
/// selection that another renderer can change while the request is queued.
pub(crate) struct GpuiRowTarget {
    pub role: OverlayRowRole,
    pub result_index: Option<usize>,
    pub clipboard_entry: Option<String>,
    pub quick_launch_path: Option<String>,
}

/// Only extend a literal command prefix. Use byte boundaries from the actual
/// input, not an expanded Unicode case-fold that could split a character.
pub(crate) fn command_completion_suffix<'a>(query: &str, title: &'a str) -> Option<&'a str> {
    let typed = query.strip_prefix(['@', '>'])?;
    let (prefix, suffix) = title.split_at_checked(typed.len())?;
    (prefix.eq_ignore_ascii_case(typed) && !suffix.is_empty()).then_some(suffix)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct AppPage {
    pub index: usize,
    pub pages: usize,
    pub total: usize,
}

impl AppPage {
    pub fn adjacent(self, forward: bool) -> Option<usize> {
        if forward {
            self.index.checked_add(1).filter(|&n| n < self.pages)
        } else {
            self.index.checked_sub(1)
        }
    }
}

impl ShimState {
    pub(crate) fn power_snapshot(&self) -> Option<super::power_menu::Snapshot> {
        (self.visible
            && !self.bento_view
            && !self.compact_view
            && !self.chat_file_picker_open
            && !self.chat_file_picker_pending
            && !self.chat_action_pending)
            .then(|| self.power_menu.current(self.show_id))
    }

    /// Clipboard temporarily owns the results surface but must not overwrite
    /// the configured search layout when the user returns to search.
    pub(crate) fn search_grid_view(&self) -> bool {
        (self.grid_view || self.app_library.is_some()) && !self.bento_view
    }

    pub(crate) fn set_query(&mut self, query: &str) -> QueryRevision {
        // Search deduplicates trimmed input. An edit which only changes the
        // surrounding whitespace has no replacement request to wait for.
        if self.query.trim() != query.trim() {
            self.query_revision.0 = self.query_revision.0.wrapping_add(1);
            self.clear_completion();
        }
        query.clone_into(&mut self.query);
        self.query_revision
    }

    #[cfg(feature = "gpui-panel")]
    pub(crate) fn native_foreground_departed(&self, show_id: u64, external: bool) -> bool {
        external && self.visible && self.show_id == show_id
            && self.native_foreground_show == Some(show_id)
    }

    pub(crate) fn clear_completion(&mut self) {
        self.completion = None;
    }

    pub(crate) fn set_completion_for(
        &mut self,
        source: QueryRevision,
        title: Option<&str>,
    ) -> bool {
        if source != self.query_revision || !self.visible || self.bento_view {
            return false;
        }
        let next =
            title.filter(|title| command_completion_suffix(self.query.trim(), title).is_some());
        if self.completion.as_deref() == next {
            return false;
        }
        self.completion = next.map(str::to_owned);
        true
    }

    pub(crate) fn completion(&self) -> Option<&str> {
        self.completion.as_deref().filter(|title| {
            self.visible
                && !self.bento_view
                && command_completion_suffix(&self.query, title).is_some()
        })
    }

    /// Read and consume the hint as one query mutation. The UI's local text
    /// can lag a reset or host edit, even without an intervening paint.
    pub(crate) fn accept_completion(
        &mut self,
        displayed_query: &str,
        displayed_title: &str,
    ) -> Option<String> {
        if self.query != displayed_query || self.completion()? != displayed_title {
            return None;
        }
        let suffix = command_completion_suffix(displayed_query, displayed_title)?;
        let next = [displayed_query, suffix].concat();
        self.set_query(&next);
        Some(next)
    }

    /// A late result/refresh may arrive after its last runtime-side check.
    /// Check under the same lock as installation, before cloning any rows.
    pub(crate) fn replace_rows(
        &mut self,
        rows: impl Into<Vec<OverlayRow>>,
        source: QueryRevision,
    ) -> bool {
        if source != self.query_revision {
            return false;
        }
        self.clipboard_return = None;
        self.rows_query_revision = source;
        self.rows = rows.into();
        self.rows_quick_launch_revision = self.quick_launch_revision;
        self.rows_revision = self.rows_revision.wrapping_add(1);
        true
    }

    pub(crate) fn clear_rows(&mut self) {
        self.app_library = None;
        self.clipboard_return = None;
        self.rows.clear();
        self.rows_query_revision = self.query_revision;
        self.rows_revision = self.rows_revision.wrapping_add(1);
    }

    pub(crate) fn replace_quick_launch_items(&mut self, items: Vec<QuickLaunchItem>) {
        if self.quick_launch_items != items {
            if self.rows.is_empty() && self.quick_launch_visible {
                // These items ARE the GPUI result list in the idle fallback.
                self.rows_revision = self.rows_revision.wrapping_add(1);
            }
            self.quick_launch_items = items;
            self.quick_launch_revision = self.quick_launch_revision.wrapping_add(1);
        }
    }

    pub(crate) fn open_clipboard(&mut self, rows: Vec<OverlayRow>) -> bool {
        if !self.visible || self.bento_view || self.rows_query_revision != self.query_revision {
            return false;
        }
        let previous = ClipboardReturn {
            rows: std::mem::take(&mut self.rows),
            selected: self.selected,
            quick_launch_revision: self.rows_quick_launch_revision,
            completion: self.completion.take(),
        };
        self.replace_rows(rows, self.query_revision);
        self.clipboard_return = Some(previous.into());
        self.selected = 0;
        self.power_menu.reset();
        self.bento_view = true;
        self.placeholder_hint = None;
        self.status_text.clear();
        true
    }

    pub(crate) fn clipboard_is_current(&self, show: u64, revision: u64, query: &str) -> bool {
        self.show_id == show && self.bento_view && self.gpui_snapshot_is_current(revision, query)
    }

    pub(crate) fn back_from_clipboard(&mut self, show: u64, revision: u64, query: &str) -> bool {
        if !self.clipboard_is_current(show, revision, query) {
            return false;
        }
        let Some(previous) = self.clipboard_return.take() else { return false };
        let previous = std::sync::Arc::unwrap_or_clone(previous);
        self.replace_rows(previous.rows, self.query_revision);
        self.selected = previous.selected;
        // An old Quick Launch list must not be reauthorized as the new generation.
        self.rows_quick_launch_revision = previous.quick_launch_revision;
        self.completion = previous.completion;
        self.bento_view = false;
        true
    }

    pub(crate) fn clipboard_owns_current_query(&self) -> bool {
        self.bento_view && self.rows_query_revision == self.query_revision
    }

    fn gpui_idle_path(&self, index: usize) -> Option<&str> {
        if self.bento_view || !self.query.trim().is_empty() {
            return None;
        }
        let item = if self.rows.is_empty() && self.quick_launch_visible {
            self.quick_launch_items.get(index)?
        } else {
            let row = self.rows.get(index)?;
            if row.role != OverlayRowRole::QuickLaunch
                || self.rows_quick_launch_revision != self.quick_launch_revision
            {
                return None;
            }
            // Don't redirect an old feed row to its new positional neighbor.
            let item = self.quick_launch_items.get(row.result_index?)?;
            if item.title != row.title || item.icon_path != row.icon_path {
                return None;
            }
            item
        };
        let path = item.path.trim();
        (!path.is_empty()).then_some(path)
    }

    pub(crate) fn gpui_pin_target(&self, index: usize) -> Option<&str> {
        if self.bento_view {
            return None;
        }
        let Some(row) = self.rows.get(index) else {
            return self.gpui_idle_path(index);
        };
        let target = match row.role {
            OverlayRowRole::QuickLaunch => return self.gpui_idle_path(index),
            OverlayRowRole::Item | OverlayRowRole::TopHit | OverlayRowRole::ShowAllApps => {
                if row.kind.eq_ignore_ascii_case("app") {
                    &row.icon_path
                } else if matches!(row.kind.as_str(), "action" | "bookmark") {
                    row.url.as_deref().filter(|url| is_web_pin_target(url))?
                } else {
                    return None;
                }
            }
            _ => return None,
        }
        .trim();
        (!target.is_empty()).then_some(target)
    }

    pub(crate) fn gpui_result_pin_is_current(
        &self,
        revision: u64,
        index: usize,
        query: &str,
        target: &str,
    ) -> bool {
        self.gpui_snapshot_is_current(revision, query)
            && self.gpui_pin_target(index) == Some(target)
    }

    pub(crate) fn gpui_snapshot_is_current(&self, revision: u64, query: &str) -> bool {
        self.visible
            && self.power_menu.current(self.show_id).page == super::power_menu::Page::Closed
            && self.rows_revision == revision
            && self.query == query
            && self.rows_query_revision == self.query_revision
    }

    /// Update the highlight without creating an activation intent.
    pub(crate) fn highlight_gpui_row(
        &mut self,
        revision: u64,
        index: usize,
        query: &str,
    ) -> Option<bool> {
        if !self.gpui_snapshot_is_current(revision, query) {
            return None;
        }
        match self.rows.get(index) {
            Some(row) if matches!(row.role, OverlayRowRole::Header | OverlayRowRole::Status) => {
                return None;
            }
            Some(row) if row.role == OverlayRowRole::QuickLaunch => {
                self.gpui_idle_path(index)?;
            }
            None => {
                self.gpui_idle_path(index)?;
            }
            _ => {}
        }
        let changed = self.selected != index;
        self.selected = index;
        Some(changed)
    }

    pub(crate) fn select_gpui_row(
        &mut self,
        revision: u64,
        index: usize,
        query: &str,
    ) -> Option<GpuiRowTarget> {
        if !self.gpui_snapshot_is_current(revision, query) {
            return None;
        }
        // The idle feed may be synthesized directly from Quick Launch before
        // actual rows arrive. Validate it here too, not just on the UI thread.
        if self.rows.is_empty() {
            let path = self.gpui_idle_path(index)?.to_owned();
            self.selected = index;
            return Some(GpuiRowTarget {
                role: OverlayRowRole::QuickLaunch,
                result_index: None,
                clipboard_entry: None,
                quick_launch_path: Some(path),
            });
        }
        let row = self.rows.get(index)?;
        if matches!(row.role, OverlayRowRole::Header | OverlayRowRole::Status) {
            return None;
        }
        let target = GpuiRowTarget {
            role: row.role,
            result_index: row.result_index,
            quick_launch_path: if row.role == OverlayRowRole::QuickLaunch {
                Some(self.gpui_idle_path(index)?.to_owned())
            } else {
                None
            },
            clipboard_entry: (row.role == OverlayRowRole::ClipboardHistory)
                .then(|| row.path.clone()),
        };
        self.selected = index;
        Some(target)
    }
}

impl Default for ShimState {
    fn default() -> Self {
        Self {
            query: String::new(),
            status_text: String::new(),
            placeholder_hint: None,
            hotkey_hint: "Ctrl+Space".into(),
            hotkey_issue_active: false,
            game_mode_enabled: false,
            grid_view: false,
            app_library: None,
            theme: Theme::Dark,
            accent_color: None,
            rows: Vec::new(),
            rows_revision: 0,
            query_revision: QueryRevision::default(),
            rows_query_revision: QueryRevision::default(),
            rows_quick_launch_revision: 0,
            selected: 0,
            visible: false,
            has_focus: false,
            hwnd: 0,
            chat_file_picker_open: false,
            chat_action_pending: false,
            chat_file_picker_pending: false,
            idle_cache_trim_ms: 90_000,
            active_memory_target_mb: 72,
            ui_warm_release_ms: 5_000,
            quick_launch_items: Vec::new(),
            quick_launch_revision: 0,
            compact_view: false,
            quick_launch_visible: false,
            bento_view: false,
            clipboard_return: None,
            completion: None,
            update_available: false,
            whats_new_pending: None,
            glass_native: false,
            pointer_over_panel: false,
            glass_frame_ready: false,
            glass_show_fallback: false,
            show_id: 0,
            native_foreground_show: None,
            power_menu: Default::default(),
            glass_light: false,
            glass_ink: 0,
            panel_background: crate::config::PanelBackground::Black,
            content_pending: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(title: &str, index: usize) -> OverlayRow {
        OverlayRow {
            role: OverlayRowRole::Item,
            result_index: Some(index),
            kind: "app".into(),
            title: title.into(),
            path: title.into(),
            icon_path: format!("{title}.lnk"),
            url: None,
            clipboard_thumbnail: None,
            clipboard_preview: None,
            tile_size: None,
            command_kind: String::new(),
            launch_count: 0,
            last_launched_at: 0,
        }
    }

    #[test]
    fn gpui_command_hints_are_bound_to_the_edit_that_requested_them() {
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let first = state.set_query("@RE");
        assert!(state.set_completion_for(first, Some("Restart")));
        assert_eq!(state.completion(), Some("Restart"));
        state.set_query("notepad");
        let newer = state.set_query("@RE");
        assert_ne!(first, newer);
        assert!(!state.set_completion_for(first, Some("Restart")));
        assert_eq!(state.accept_completion("@RE", "Restart"), None);

        assert!(state.set_completion_for(newer, Some("Restart")));
        assert!(!state.set_completion_for(first, None));
        assert_eq!(state.accept_completion("@R", "Restart"), None);
        assert_eq!(state.accept_completion("@RE", "Reload"), None);
        assert_eq!(
            state.accept_completion("@RE", "Restart").as_deref(),
            Some("@REstart")
        );
        assert_eq!(state.query, "@REstart");
        assert_ne!(newer, state.query_revision);
        assert_eq!(state.accept_completion("@REstart", "Restart"), None);
    }

    #[test]
    fn gpui_command_hint_is_hidden_on_space_bento_and_reopen() {
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let source = state.set_query("@ap ");
        assert!(state.set_completion_for(source, Some("apps")));
        assert_eq!(state.accept_completion("@ap ", "apps"), None);
        assert_eq!(state.set_query("@ap"), source);
        assert_eq!(state.completion(), Some("apps"));
        state.bento_view = true;
        assert_eq!(state.accept_completion("@ap", "apps"), None);

        state.visible = false;
        state.bento_view = false;
        state.set_query("");
        assert!(!state.set_completion_for(source, Some("apps")));
        state.visible = true;
        state.set_query("@ap");
        assert!(!state.set_completion_for(source, Some("apps")));
        assert_eq!(state.completion(), None);
    }

    #[test]
    fn gpui_command_suffix_uses_character_boundaries_and_literal_prefixes() {
        assert_eq!(command_completion_suffix(">Ré", "Réglages"), Some("glages"));
        assert_eq!(command_completion_suffix("@a", "éclair"), None);
        assert_eq!(command_completion_suffix("@apps", "apps"), None);
        assert_eq!(command_completion_suffix("smtp@ap", "apps"), None);
        assert_eq!(command_completion_suffix("@", "apps"), Some("apps"));
    }

    #[test]
    fn gpui_retained_rows_cannot_dispatch_until_their_search_is_current() {
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let a = state.set_query("alpha");
        assert!(state.replace_rows(vec![app("Alpha", 0), app("Alpine", 1)], a));
        let painted = state.rows_revision;
        state.selected = 1;

        // Both Enter and click submit the painted revision + the text that
        // the panel currently mirrors. Record indices only; do not launch.
        let mut dispatched = Vec::new();
        let mut submit = |state: &mut ShimState, revision, query: &str| {
            if let Some(target) = state.select_gpui_row(revision, 0, query) {
                dispatched.push(target.result_index.unwrap());
            }
        };
        let b = state.set_query("beta");
        submit(&mut state, painted, "alpha"); // old click before next frame
        submit(&mut state, painted, "beta"); // Enter/repainted row after mirror
        assert_eq!(state.selected, 1);
        assert!(!state.gpui_result_pin_is_current(painted, 0, "beta", "Alpha.lnk"));
        assert!(!state.replace_rows(vec![app("Late alpha refresh", 7)], a));
        assert_eq!(state.rows[0].title, "Alpha"); // busy/pending display stays
        assert_eq!(state.rows_revision, painted);

        assert!(state.replace_rows(vec![app("Beta", 2)], b));
        let fresh = state.rows_revision;
        submit(&mut state, painted, "beta"); // queued old click cannot redirect
        submit(&mut state, fresh, "beta");
        assert_eq!(dispatched, [2]);
        assert!(state.gpui_result_pin_is_current(fresh, 0, "beta", "Beta.lnk"));
    }

    #[test]
    fn gpui_retyped_query_waits_for_new_reply_but_whitespace_reuses_warm_rows() {
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let old = state.set_query("app");
        state.replace_rows(vec![app("Old", 0)], old);
        let painted = state.rows_revision;
        let middle = state.set_query("other");
        let latest = state.set_query("app");
        assert_ne!(old, latest);
        assert!(state.select_gpui_row(painted, 0, "app").is_none());
        // Late results (including a republished stale row set) did not gain
        // the current identity just because the input text is identical.
        assert!(!state.replace_rows(vec![app("Old", 0)], old));
        assert!(!state.replace_rows(vec![app("Intermediate", 1)], middle));
        assert!(state.replace_rows(vec![app("Fresh", 2)], latest));
        let fresh = state.rows_revision;
        assert!(state.select_gpui_row(painted, 0, "app").is_none());
        assert_eq!(state.set_query(" app "), latest);
        assert_eq!(
            state
                .select_gpui_row(fresh, 0, " app ")
                .unwrap()
                .result_index,
            Some(2)
        );
    }

    #[test]
    fn gpui_power_rejects_search_actions_queued_behind_the_modal() {
        use super::super::power_menu::Intent;
        let mut state = ShimState { visible: true, ..Default::default() };
        let query = state.set_query("app");
        state.replace_rows(vec![app("App", 0)], query);
        let painted = state.rows_revision;
        let closed = state.power_snapshot().unwrap();
        assert_eq!(state.power_menu.apply(closed, Intent::Open), Some(None));
        assert!(state.select_gpui_row(painted, 0, "app").is_none());
        assert!(state.highlight_gpui_row(painted, 0, "app").is_none());
        let choices = state.power_snapshot().unwrap();
        assert_eq!(state.power_menu.apply(choices, Intent::Back), Some(None));
        assert_eq!(state.select_gpui_row(painted, 0, "app").unwrap().result_index, Some(0));
    }

    #[test]
    fn gpui_clipboard_borrows_opening_action_generation_not_later_input() {
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let open = state.set_query("@clip");
        state.replace_rows(vec![app("Clipboard history", 4)], open);
        let action = state
            .select_gpui_row(state.rows_revision, 0, "@clip")
            .unwrap();
        assert_eq!(action.result_index, Some(4));
        let mut clip = app("Harmless clipboard text", 0);
        clip.role = OverlayRowRole::ClipboardHistory;
        clip.path = "entry-17".into();
        assert!(state.replace_rows(vec![clip.clone()], state.rows_query_revision));
        state.bento_view = true;
        assert!(state.clipboard_owns_current_query());
        let bento = state.rows_revision;
        assert_eq!(
            state
                .select_gpui_row(bento, 0, "@clip")
                .unwrap()
                .clipboard_entry
                .as_deref(),
            Some("entry-17")
        );
        state.set_query("different");
        state.set_query("@clip");
        assert!(!state.clipboard_owns_current_query());
        assert!(state.select_gpui_row(bento, 0, "@clip").is_none());
        assert!(!state.replace_rows(vec![clip], open));
    }

    #[test]
    fn clipboard_back_restores_only_the_exact_opening_results_and_selection() {
        let mut s = ShimState { visible: true, ..Default::default() };
        s.set_query("@clip");
        let original = vec![app("Test command A", 0), app("Test command B", 1)];
        s.replace_rows(original.clone(), s.query_revision);
        s.selected = 1;
        s.completion = Some("@clipboard".into());
        let mut tile = app("Synthetic tile", 0);
        tile.role = OverlayRowRole::ClipboardHistory;
        let clips = vec![tile];
        assert!(s.open_clipboard(clips.clone()));
        let rev = s.rows_revision;
        assert!(!s.back_from_clipboard(s.show_id, rev.wrapping_sub(1), "@clip"));
        assert!(!s.back_from_clipboard(s.show_id + 1, rev, "@clip"));
        assert!(s.back_from_clipboard(s.show_id, rev, "@clip"));
        assert_eq!(s.rows, original);
        assert_eq!(s.selected, 1);
        assert_eq!(s.completion.as_deref(), Some("@clipboard"));
        assert!(!s.back_from_clipboard(s.show_id, rev, "@clip"));
        assert!(s.open_clipboard(clips));
        let rev = s.rows_revision;
        s.set_query("other");
        s.set_query("@clip");
        assert!(!s.back_from_clipboard(s.show_id, rev, "@clip"));
        s.clear_rows();
        assert!(s.clipboard_return.is_none());
    }

    #[test]
    fn gpui_idle_quick_launch_uses_painted_path_for_synthetic_and_feed_rows() {
        let mut state = ShimState {
            visible: true,
            quick_launch_visible: true,
            ..Default::default()
        };
        let mut item = QuickLaunchItem {
            kind: "app".into(),
            title: "Notes".into(),
            path: "notes.lnk".into(),
            subtitle: String::new(),
            icon_path: "Notes.lnk".into(),
            is_pinned: true,
        };
        state.replace_quick_launch_items(vec![item.clone()]);
        let synthetic = state.rows_revision;
        assert_eq!(
            state
                .select_gpui_row(synthetic, 0, "")
                .unwrap()
                .quick_launch_path
                .as_deref(),
            Some("notes.lnk")
        );
        item.path = "other.lnk".into();
        state.replace_quick_launch_items(vec![item.clone()]);
        assert!(state.select_gpui_row(synthetic, 0, "").is_none());
        let mut feed = app("Notes", 0);
        feed.role = OverlayRowRole::QuickLaunch;
        state.replace_rows(vec![feed], state.query_revision);
        let painted = state.rows_revision;
        assert_eq!(
            state
                .select_gpui_row(painted, 0, "")
                .unwrap()
                .quick_launch_path
                .as_deref(),
            Some("other.lnk")
        );
        state.set_query("not");
        assert!(state.select_gpui_row(painted, 0, "not").is_none());
    }

    #[test]
    fn gpui_result_menu_uses_painted_row_not_hover_or_replacement() {
        use super::super::result_context::{ResultAction, ResultActionRequest};
        let mut s = ShimState {
            visible: true,
            ..Default::default()
        };
        let generation = s.set_query("term");
        s.replace_rows(vec![app("Original", 22), app("Hovered", 98)], generation);
        let req = ResultActionRequest {
            rows_revision: s.rows_revision,
            index: 0,
            query: "term".into(),
            action: ResultAction::Open,
            uninstall_revision: None,
        };
        s.selected = 1;
        let Some(OverlayEvent::SubmitGpui {
            rows_revision,
            row_index,
            query,
        }) = s.resolve_result_action(req.clone())
        else {
            panic!("expected a guarded submit");
        };
        assert_eq!(
            s.select_gpui_row(rows_revision, row_index, &query)
                .unwrap()
                .result_index,
            Some(22)
        );
        s.replace_rows(vec![app("Reused index", 55)], generation);
        assert!(s.resolve_result_action(req.clone()).is_none());

        let fresh = ResultActionRequest {
            rows_revision: s.rows_revision,
            ..req
        };
        s.set_query("other");
        s.set_query("term"); // even the same query text is a different generation
        assert!(s.resolve_result_action(fresh).is_none());
    }

    #[test]
    fn gpui_result_menu_actions_derive_from_host_kind_and_canonical_path() {
        use super::super::result_context::{ResultAction::*, ResultActionRequest};
        let mut s = ShimState {
            visible: true,
            ..Default::default()
        };
        let generation = s.set_query("term");
        let mut a = app("Original", 3);
        a.icon_path = r"C:\apps\real.lnk".into();
        a.path = "Display publisher".into();
        let mut file = app("Document", 5);
        file.kind = "file".into();
        file.icon_path = r"C:\docs\note.txt".into();
        let mut web = app("Website", 7);
        web.kind = "action".into();
        web.url = Some("https://example.org/".into());
        let mut header = app("Apps", 8);
        header.role = OverlayRowRole::Header;
        s.replace_rows(vec![a, file, web, header], generation);
        let revision = s.rows_revision;
        let req = |index, action| ResultActionRequest {
            rows_revision: revision,
            index,
            query: "term".into(),
            uninstall_revision: None,
            action,
        };
        for (index, action, name, path) in [
            (0, RunAs, "runas", r"C:\apps\real.lnk"),
            (1, CopyPath, "copypath", r"C:\docs\note.txt"),
            (1, OpenFolder, "openfolder", r"C:\docs\note.txt"),
        ] {
            assert!(
                matches!(s.resolve_result_action(req(index, action)), Some(OverlayEvent::ContextAction(ref verb, _, ref p)) if verb == name && p == path)
            );
        }
        for action in [Pin, Unpin] {
            assert!(
                matches!(s.resolve_result_action(req(2, action)), Some(OverlayEvent::SetGpuiResultPin { target, pinned, .. }) if &*target == "https://example.org/" && pinned == (action == Pin))
            );
        }
        for (index, action) in [
            (0, Uninstall), // no verified installation for this synthetic app
            (1, RunAs),
            (1, Pin),
            (2, Uninstall),
            (2, OpenFolder),
            (3, Open),
            (99, Open),
        ] {
            assert!(s.resolve_result_action(req(index, action)).is_none());
        }
        s.bento_view = true;
        assert!(s.resolve_result_action(req(0, Open)).is_none());
        s.bento_view = false;
        s.visible = false;
        assert!(s.resolve_result_action(req(0, RunAs)).is_none());
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_typed_feed_exposes_only_the_current_query_generation_after_reopen() {
        let state = SharedState::new(ShimState::default().into());
        let changes = state.lock().unwrap().observe();
        assert!(changes.take());
        let old = {
            let mut host = state.lock().unwrap();
            host.visible = true;
            let old = host.set_query("a");
            assert!(host.replace_rows(vec![app("Before", 2)], old));
            old
        };
        assert!(changes.take());
        let old_rows = state.lock().unwrap().rows_revision;
        {
            let mut host = state.lock().unwrap();
            // A hide/reset/reopen with the *same text*, all before the next frame.
            host.visible = false;
            host.set_query("");
            host.clear_rows();
            host.visible = true;
            let current = host.set_query("a");
            assert!(!host.replace_rows(vec![app("Late", 3)], old));
            assert!(host.replace_rows(vec![app("After", 5)], current));
        }
        assert!(changes.take());
        {
            let host = state.lock().unwrap();
            assert_eq!(host.rows[0].title, "After");
            assert_ne!(host.rows_revision, old_rows);
        }
        assert!(!changes.take(), "rendering a snapshot is not a publication");
        assert!(state.lock().unwrap().select_gpui_row(old_rows, 0, "a").is_none());
    }

    #[test]
    fn content_pending_defaults_false() {
        assert!(!ShimState::default().content_pending);
    }

    #[test]
    #[cfg(feature = "gpui-panel")]
    fn native_focus_loss_only_dismisses_the_show_that_owned_foreground() {
        let mut state = ShimState { visible: true, show_id: 7, ..Default::default() };
        assert!(!state.native_foreground_departed(7, true)); // initial acquisition pending
        state.native_foreground_show = Some(7);
        assert!(state.native_foreground_departed(7, true));
        assert!(!state.native_foreground_departed(7, false)); // regained focus or no foreground
        state.show_id = 8;
        assert!(!state.native_foreground_departed(7, true));
        assert!(!state.native_foreground_departed(8, true));
        state.native_foreground_show = Some(8);
        state.visible = false;
        assert!(!state.native_foreground_departed(8, true));
    }

    #[test]
    fn app_library_grid_is_transient_and_cannot_reuse_earlier_row_actions() {
        let page = super::AppPage { index: 0, pages: 2, total: 90 };
        assert_eq!(page.adjacent(false), None);
        assert_eq!(page.adjacent(true), Some(1));
        assert_eq!(super::AppPage { index: 1, ..page }.adjacent(true), None);
        let mut state = ShimState { visible: true, app_library: Some(page), ..Default::default() };
        assert!(state.search_grid_view());
        state.replace_rows(vec![app("First", 0)], state.query_revision);
        let painted = state.rows_revision;
        state.replace_rows(vec![app("Next", 0)], state.query_revision);
        assert!(state.select_gpui_row(painted, 0, "").is_none());
        state.clear_rows();
        assert!(!state.search_grid_view());
        assert!(state.app_library.is_none());
    }

    #[test]
    fn gpui_grid_preference_survives_clipboard_view() {
        let mut state = ShimState {
            grid_view: true,
            ..Default::default()
        };
        assert!(state.search_grid_view());
        state.bento_view = true;
        assert!(!state.search_grid_view());
        state.bento_view = false;
        assert!(state.search_grid_view());
        state.grid_view = false;
        assert!(!state.search_grid_view());
    }
}
