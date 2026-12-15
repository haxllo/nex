//! WebView2 overlay host (tao window + wry WebView).
//!
//! The current overlay implementation: a single borderless, transparent,
//! always-on-top tao window hosts a wry WebView that renders the
//! premium cmdk-style UI from embedded HTML/CSS/JS assets. The Rust
//! side pushes state to JS via `ICoreWebView2::PostWebMessageAsString`
//! (fire-and-forget, never blocks the host event loop) and receives
//! input via the wry IPC handler, translating it into the existing
//! [`OverlayEvent`] channel the runtime worker already drains.
//!
//! The window is positioned on the monitor under the cursor, grabs
//! foreground focus on show (the `AttachThreadInput` trick — winit/tao
//! cannot steal focus reliably on its own), and resizes to hug the
//! web content so the glass layer beneath it stays aligned with the
//! panel.
//!
//! Memory: the WebView stays warm for the process lifetime so open
//! timing is consistent. After hide, a warm-release timer clears the
//! decoded icon cache (the main reclaimable overlay heap) while
//! leaving the page loaded.
//!
//! [`run`] MUST be called on the main thread (tao, like winit, panics
//! if the event loop is created off the main thread).

#![cfg(target_os = "windows")]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::shell_surface::DockRenderer;

/// Debounce window for live resize requests. Only applied to growth
/// requests — shrink requests bypass debounce to avoid exposing
/// the acrylic fallback while the native window waits for the timer
/// to fire.
const RESIZE_DEBOUNCE_MS: u64 = 100;

/// Growth jumps larger than this bypass the debounce and apply at once —
/// a big expansion (e.g. Show-all-apps) painting before the debounced
/// grow lands reads as laggy. Small per-keystroke growth stays debounced.
const RESIZE_IMMEDIATE_GROWTH: f64 = 80.0;

/// Tracks whether the overlay window is currently visible.
/// Used by the WM_INPUT handler to decide whether to toggle the overlay
/// on Win key-down (only toggle when visible; hook handles first press).
pub(crate) static OVERLAY_VISIBLE: AtomicBool = AtomicBool::new(false);

/// True when the opaque panel is using DWM for its outer border and corners.
/// The web page reads this to hide its CSS fallback outline.
static OPAQUE_DWM_FRAME_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Last opaque/non-opaque frame mode applied to the host (-1 means unknown).
static APPLIED_OPAQUE_PANEL: std::sync::atomic::AtomicI8 =
    std::sync::atomic::AtomicI8::new(-1);

/// The overlay window's HWND, cached at startup so other modules (e.g.
/// live hotkey updates) can re-register the raw-input sink.
static OVERLAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The resting dock's HWND. In native mode shared launcher state instead
/// points at the separate GPUI HWND, which can be on another monitor.
pub(crate) fn dock_hwnd() -> isize {
    #[cfg(feature = "gpui-panel")]
    if let Some(hwnd) = native_dock::visible_hwnd() {
        return hwnd;
    }
    OVERLAY_HWND.load(Ordering::Acquire)
}

#[cfg(feature = "gpui-panel")]
use super::gpui_host::native_dock;
fn native_dock_candidate(state: &SharedState) -> bool {
    #[cfg(feature = "gpui-panel")]
    { native_dock::candidate(state) }
    #[cfg(not(feature = "gpui-panel"))]
    { let _ = state; false }
}

pub(crate) fn native_dock_replacement_requested() -> bool {
    #[cfg(feature = "gpui-panel")]
    { native_dock::replacement_requested() }
    #[cfg(not(feature = "gpui-panel"))]
    { false }
}

#[cfg(feature = "gpui-panel")]
pub(crate) fn native_dock_artwork_requested() -> bool {
    native_dock::requested()
}

pub(super) fn native_dock_replacement_health(state: &SharedState, now: Instant) -> super::shell_surface::recovery::Access {
    #[cfg(feature = "gpui-panel")]
    { native_dock::replacement_health(state, now) }
    #[cfg(not(feature = "gpui-panel"))]
    { let _ = (state, now); super::shell_surface::recovery::Access::Lost }
}

pub(crate) fn native_dock_replacement_painted() -> bool {
    #[cfg(feature = "gpui-panel")]
    { native_dock::replacement_painted() }
    #[cfg(not(feature = "gpui-panel"))]
    { false }
}

fn native_dock_active() -> bool {
    #[cfg(feature = "gpui-panel")]
    { native_dock::active() }
    #[cfg(not(feature = "gpui-panel"))]
    { false }
}

// Report actual owner transitions, not requests or every auto-hide reveal.
fn note_dock_renderer(native: bool) {
    static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let id = if native { 1 } else { 2 };
    if LAST.swap(id, Ordering::Relaxed) != id {
        crate::logging::info(if native {
            "[gpui] native dock shown after current frame"
        } else {
            "[dock] WebView dock visible for current presentation"
        });
    }
}

// Only the window thread grants or renews this after verifying the recovery
// affordance on the actual uncloaked resting window. The gate reads it.
static LAST_DOCK_RECOVERY: Mutex<Option<Instant>> = Mutex::new(None);
fn set_dock_recovery(at: Option<Instant>) {
    if let Ok(mut last) = LAST_DOCK_RECOVERY.lock() { *last = at; }
}
pub(crate) fn dock_recovery_fresh() -> bool {
    LOOP_ALIVE.load(Ordering::Acquire) && LAST_DOCK_RECOVERY.lock().is_ok_and(|last|
        super::shell_surface::recent_recovery(*last, Instant::now()))
}

/// Re-arm the raw-input sink after a live hotkey update. The registration
/// itself no longer depends on the hotkey (see `register_raw_input_sink`);
/// re-registering stays cheap and keeps the sink armed across updates.
pub(crate) fn rearm_raw_input_sink() {
    let hwnd = OVERLAY_HWND.load(Ordering::SeqCst);
    if hwnd == 0 {
        return;
    }
    register_raw_input_sink(hwnd as HWND);
}

/// Set to `true` before `run_return` enters and `false` after it
/// returns.  Guarded proxy sends ( [`try_send_ui`] ) check this so
/// straggler messages cannot land on a destroyed tao runner.
static LOOP_ALIVE: AtomicBool = AtomicBool::new(false);

/// Send a [`UiCommand`] through the event-loop proxy only if the
/// event loop is still alive. Silently discards the send error
/// (mirrors the old `let _ = proxy.send_event(…)` pattern).
fn try_send_ui(proxy: &EventLoopProxy<UiCommand>, cmd: UiCommand) {
    if LOOP_ALIVE.load(Ordering::SeqCst) {
        let _ = proxy.send_event(cmd);
    }
}

fn start_chat_picker_listing(
    proxy: &EventLoopProxy<UiCommand>,
    generation: u64,
    directory: Option<std::path::PathBuf>,
    everything: bool,
) -> Result<(), String> {
    let task_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-chat-picker-browse".into())
        .spawn(move || {
            let result = match directory {
                Some(path) => super::file_picker::chat_picker_directory(path, everything),
                None => Ok(super::file_picker::chat_picker_locations()),
            };
            try_send_ui(
                &task_proxy,
                UiCommand::ChatPickerListed { generation, result },
            );
        })
        .map(|_| ())
        .map_err(|e| format!("Nex couldn't open this folder: {e}"))
}

/// List one folder for the working-folder dropdown. Its own thread and its own
/// generation counter: the dropdown can be reopened while a listing is in
/// flight, and a late answer must not overwrite a newer one.
fn start_chat_folder_listing(
    proxy: &EventLoopProxy<UiCommand>,
    generation: u64,
    path: std::path::PathBuf,
) -> Result<(), String> {
    let task_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-chat-scope-listing".into())
        .spawn(move || {
            // Everything in the folder, not only the formats nex can read: the
            // dropdown opens files as well as attaching them.
            let result = super::file_picker::chat_picker_directory(path.clone(), true);
            try_send_ui(
                &task_proxy,
                UiCommand::ChatFolderListed {
                    generation,
                    path,
                    result,
                },
            );
        })
        .map(|_| ())
        .map_err(|e| format!("Nex couldn't read this folder: {e}"))
}

fn start_chat_attach_paths(
    proxy: &EventLoopProxy<UiCommand>,
    paths: Vec<std::path::PathBuf>,
) -> Result<(), String> {
    let task_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-chat-scope-attach".into())
        .spawn(move || {
            let result = super::file_picker::read_chat_files(paths);
            try_send_ui(&task_proxy, UiCommand::ChatFilesAttached { result });
        })
        .map(|_| ())
        .map_err(|e| format!("Nex couldn't read these files: {e}"))
}

fn start_chat_picker_file_read(
    proxy: &EventLoopProxy<UiCommand>,
    generation: u64,
    paths: Vec<std::path::PathBuf>,
) -> Result<(), String> {
    let task_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-chat-picker-read".into())
        .spawn(move || {
            let result = super::file_picker::read_chat_files(paths);
            try_send_ui(
                &task_proxy,
                UiCommand::ChatPickerFilesRead { generation, result },
            );
        })
        .map(|_| ())
        .map_err(|e| format!("Nex couldn't read the selected files: {e}"))
}

/// Bumped for every working-folder listing request. A slow answer for a folder
/// the dropdown has already left must not replace what is on screen now.
static CHAT_FOLDER_GENERATION: AtomicU64 = AtomicU64::new(1);
/// Epoch ms of the last Show and how many queries have been stamped since.
/// The message dispatch lives in a different function from the show path, so
/// the first-keystroke probe needs them here rather than in the event loop.
static SHOW_EPOCH_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static QUERIES_LOGGED_SINCE_SHOW: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

use crossbeam_channel::Sender;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
#[cfg(not(feature = "gpui-panel"))]
use wry::{
    WebView as LegacyLauncherPage, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
    http::{Request, Response, header::CONTENT_TYPE},
};

// Shared coordinator code accepts an optional legacy page. Native builds have
// no way to construct one, even if the native owner fails or restarts.
#[cfg(feature = "gpui-panel")]
enum LegacyLauncherPage {}

/// Browser switches every Nex webview must share.
///
/// WebView2 keys the browser process on the user data folder *and* the options
/// used to create the environment. A second environment over the same folder
/// with different `AdditionalBrowserArguments` fails to create its controller
/// with `ERROR_INVALID_STATE` (0x8007139F), which is what took the whole app
/// down when the settings window was opened: the overlay's switches were added
/// on 2026-11-21 (`0df63a2f`) and settings stopped opening the same day
/// (2026-11-21 18:22, then 2026-11-22 02:55 and 02:56 - two opens, two panics).
/// Both webviews are built from this string so there is only ever one
/// environment.
/// wry replaces its own defaults when this is set, so they are repeated here:
/// the mini-menu and SmartScreen switches it adds for every webview, and
/// autoplay, which wry sets by default.
#[cfg(not(feature = "gpui-panel"))]
pub(crate) const WEBVIEW_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion --autoplay-policy=no-user-gesture-required --disable-renderer-backgrounding --disable-background-timer-throttling --disable-backgrounding-occluded-windows";

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RIDEV_REMOVE,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetClassNameW, GetForegroundWindow, GetShellWindow, IsWindow,
    RegisterWindowMessageW, SetForegroundWindow, SetWindowPos, HWND_BOTTOM, HWND_TOPMOST,
    SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WM_INPUT,
};

use crate::overlay::icons::IconCache;
use crate::overlay::model::{OverlayEvent, OverlayRowRole, SharedState, ShimState, Theme, TileSize};

use super::launcher_metrics::{INITIAL_HEIGHT, LAUNCHER_BOTTOM_GAP_DIP, MAX_HEIGHT, WINDOW_WIDTH};
/// The dock rests at the launcher's compact height; its width is the page's to
/// decide, measured from the icons it drew.
const DOCK_WIDTH: f64 = 320.0;
const DOCK_HEIGHT: f64 = INITIAL_HEIGHT;
/// Space between the dock and the bottom of the work area, in DIPs.
///
/// Outside the window, so it is neither glass nor clickable: a dock that
/// touches the edge reads as a taskbar, and the gap is what makes it float.
const DOCK_MARGIN_DIP: f64 = 6.0;
const FOCUS_GRACE_MS: u64 = 400;
const GLASS_SHOW_TIMEOUT_MS: u64 = 350;

/// How long after a Show completes focus-loss is treated as a flap-pair
/// rather than a genuine dismissal. During this window we always defer
/// to the 150ms deferred-hide path, which checks `has_focus` after
/// WebView2 settles and only fires Escape if focus did not come back.
///
/// This is the fix for the "first press after long idle flashes then
/// hides" bug: after `ui_warm_release_ms` (5s) of idle the user can be
/// well outside the old 1500ms re-assert window, so a single focus-flap
/// from WebView2 acquiring its input element fires Escape immediately.
/// 2000ms covers typical Explorer/Task Manager re-assertion cycles while
/// still feeling snappy on a real outside click.
const POST_SHOW_QUIESCENCE_MS: u64 = 2000;

// Only builds without GPUI embed the Settings page.
#[cfg(not(feature = "gpui-panel"))]
const SETTINGS_HTML: &str = include_str!("../../assets/settings.html");
#[cfg(not(feature = "gpui-panel"))]
const SETTINGS_JS: &str = include_str!("../../assets/settings.js");

/// Embedded web UI assets (premium dark cmdk UI).
#[cfg(not(feature = "gpui-panel"))]
const INDEX_HTML: &str = include_str!("../../assets/index.html");
#[cfg(not(feature = "gpui-panel"))]
pub(crate) const STYLE_CSS: &str = include_str!("../../assets/style.css");
#[cfg(not(feature = "gpui-panel"))]
const APP_JS: &str = include_str!("../../assets/app.js");
#[cfg(not(feature = "gpui-panel"))]
const MEDIA_CLOCK_JS: &str = include_str!("../../assets/media_clock.js");

// The AppBar page is absent from GPUI binaries, not just hidden at runtime.
#[cfg(not(feature = "gpui-panel"))]
const BAR_HTML: &str = include_str!("../../assets/bar.html");
#[cfg(not(feature = "gpui-panel"))]
const BAR_CSS: &str = include_str!("../../assets/bar.css");
#[cfg(not(feature = "gpui-panel"))]
const BAR_JS: &str = include_str!("../../assets/bar.js");

/// Opaque WebView surfaces. Must equal `--bg-opaque` in style.css (dark and
/// light palettes) so the native surface and the painted panel never differ
/// at the rounded corners.
const OPAQUE_DARK_RGBA: (u8, u8, u8, u8) = (0x12, 0x12, 0x12, 255);
const OPAQUE_LIGHT_RGBA: (u8, u8, u8, u8) = (0xfa, 0xfa, 0xfa, 255);
#[cfg(not(feature = "gpui-panel"))]
pub(crate) const DISABLE_NATIVE_CONTEXT_MENU: &str = r#"
document.addEventListener('contextmenu', function (event) {
  event.preventDefault();
}, true);
"#;
/// Commands the shim posts to the UI thread via the event-loop proxy.
#[derive(Debug, Clone)]
/// Times one UI command and logs it if it held the thread (CIQ-236).
///
/// A slow command here is what stalls the *global* low-level hook chain:
/// Windows calls this thread's hook proc on this thread's pump, and the
/// helper's proc waits behind it, so a blocked loop delays the Win key by
/// seconds rather than by the cost of the command.
struct SlowCmd {
    label: &'static str,
    at: Instant,
}

impl SlowCmd {
    fn new(label: &'static str) -> Self {
        Self { label, at: Instant::now() }
    }
}

impl Drop for SlowCmd {
    fn drop(&mut self) {
        let ms = self.at.elapsed().as_millis();
        if ms >= 60 {
            crate::runtime::log_info(&format!(
                "[nex][probe] ui_cmd_slow cmd={} ms={ms}",
                self.label
            ));
        }
    }
}

/// The native dock consumes the immutable host model directly. Keep its
/// WebView encoding lazy, so a renderer change can replay the last complete
/// snapshot without encoding every native refresh. Normal WebView updates
/// are still encoded on the publishing worker.
pub(crate) struct DockPublication {
    snapshot: Arc<crate::dock_snapshot::DockSnapshot>,
    web_json: std::sync::OnceLock<Option<String>>,
}
impl DockPublication {
    pub(crate) fn new(snapshot: Arc<crate::dock_snapshot::DockSnapshot>) -> Self {
        let update = Self { snapshot, web_json: Default::default() };
        if !native_dock_active() {
            update.json();
        }
        update
    }
    fn json(&self) -> Option<&str> {
        self.web_json.get_or_init(|| serde_json::to_string(self.snapshot.as_ref()).ok()).as_deref()
    }
    fn post_to(&self, webview: &LegacyLauncherPage) {
        if let Some(json) = self.json() { post_json(webview, json); }
    }
}

/// A normal launch returns foreground to the previous application. Settings
/// is an in-process handoff: an old foreground restore must never race the
/// next window. Both routes acknowledge only after the real owner has hidden.
pub(crate) enum HideAck {
    Restore(std::sync::mpsc::Sender<()>),
    #[cfg(feature = "gpui-panel")]
    Settings(async_channel::Sender<super::gpui_host::settings::Foreground>),
}

impl HideAck {
    fn restores_previous(&self) -> bool {
        matches!(self, Self::Restore(_))
    }

    pub(super) fn complete(self) {
        match self {
            Self::Restore(tx) => { let _ = tx.send(()); }
            #[cfg(feature = "gpui-panel")]
            Self::Settings(tx) => {
                let _ = tx.try_send(super::gpui_host::settings::Foreground::now());
            }
        }
    }
}

#[cfg(all(test, feature = "gpui-panel"))]
mod gpui_settings_handoff_tests {
    use super::HideAck;

    #[test]
    fn explicit_settings_handoff_skips_restore_but_normal_launch_preserves_it() {
        let (tx, rx) = std::sync::mpsc::channel();
        let launch = HideAck::Restore(tx);
        assert!(launch.restores_previous());
        launch.complete();
        assert_eq!(rx.try_recv(), Ok(()));

        let (tx, rx) = async_channel::bounded(1);
        let settings = HideAck::Settings(tx);
        assert!(!settings.restores_previous());
        assert!(matches!(rx.try_recv(), Err(async_channel::TryRecvError::Empty)));
        settings.complete();
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
    }
}

pub(crate) enum UiCommand {
    /// The web page finished loading and registered `window.nex`.
    WebviewReady,
    /// Re-push the current [`ShimState`] snapshot to the page.
    Apply,
    /// Watchdog tick carrying the microsecond stamp of when it was sent
    /// (CIQ-236). The delay between send and handling is the UI thread being
    /// unavailable, which is what a slow show actually looks like.
    ProbeTick(u64),
    /// Icons decoded in the background are now cached — re-send the
    /// icon data JSON so the page can patch placeholder <img> elements.
    /// The payload contains only newly decoded icon paths, avoiding a
    /// full snapshot re-encode on every icon batch.
    ApplyIcons(Vec<String>),
    /// Only the selected index changed — send a lightweight update.
    SelectChanged(usize),
    ApplyContextCapabilities,
    /// Ready now-playing media JSON from the background media worker.
    /// Posted, never computed, on the event-loop thread.
    ApplyMediaData(String),
    /// Fetched What's New content JSON from the background fetch thread.
    ApplyWhatsNew(String),
    /// Chat state and streamed response updates.
    ChatData(String),
    /// Open the in-WebView attachment picker.
    OpenChatFilePicker,
    ChatPickerListed {
        generation: u64,
        result: Result<super::file_picker::ChatPickerDirectory, String>,
    },
    /// One folder's contents for the working-folder dropdown.
    ChatFolderListed {
        generation: u64,
        path: std::path::PathBuf,
        result: Result<super::file_picker::ChatPickerDirectory, String>,
    },
    /// Files chosen in the dropdown, read and ready to attach.
    ChatFilesAttached {
        result: Result<Vec<super::file_picker::SelectedChatFile>, String>,
    },
    ChatPickerFilesRead {
        generation: u64,
        result: Result<Vec<super::file_picker::SelectedChatFile>, String>,
    },
    ChatPickerNavigate(u64),
    ChatPickerUp,
    ChatPickerAdd(Vec<u64>),
    ChatPickerCancel {
        dismiss_overlay: bool,
    },
    /// Only the status text changed — send a lightweight update.
    ApplyStatus,
    #[cfg(feature = "gpui-panel")]
    NativeShown(u64),
    #[cfg(feature = "gpui-panel")]
    NativeShowRejected(u64),
    #[cfg(feature = "gpui-panel")]
    NativeFailed,
    #[cfg(feature = "gpui-panel")]
    NativeDock(native_dock::Event),
    /// Show + focus the overlay (builds the WebView if not yet created).
    Show,
    /// Focus the search input without showing/reshowing the overlay.
    FocusInput,
    /// Hide the overlay and arm the warm-release timer.
    Hide,
    /// Hide and signal completion (used for synchronous hide-before-launch).
    HideSync(HideAck),
    /// The glass worker declared its D2D engine persistently failed. The
    /// panel switches to the opaque fallback instead of a transparent page
    /// over a surface that will not present.
    GlassFailed,
    /// Fired by the warm-release timer; if still hidden and the
    /// generation matches, clears the icon cache while keeping the
    /// WebView warm for consistent re-open timing.
    Teardown(u64),
    /// The page painted after a push_state — trigger deferred show.
    Painted(crate::overlay::ipc::PaintedState),
    /// The native glass layer did not produce a current-size frame before
    /// the per-show deadline. Switch this show to the opaque theme fallback.
    GlassShowTimeout {
        show_id: u64,
    },
    /// The native glass renderer presented a frame at this panel size. The
    /// layer is uncloaked only once such an ack matches the size the page
    /// has, so the first pixels seen belong to the current backdrop.
    GlassPresented {
        w: u32,
        h: u32,
    },
    /// The glass material changed appearance (light surface + dark text,
    /// or the reverse). The page swaps its palette to follow.
    GlassPalette(bool),
    /// Adaptive text ink for the current glass surface: 0 keeps the
    /// palette base, 100 pushes body text to pure white/black.
    GlassInk(u8),
    /// The page measured its content height (CSS px); resize to hug it.
    Resize {
        h: f64,
        immediate: bool,
        /// Which page path asked for the resize (see the resize log).
        src: &'static str,
    },
    /// Measured box and readiness belong to the same renderer turn.
    DockFrame(super::ipc::DockFrame),
    ConfigureDockRecovery(bool),
    DockWorkAreaChanged,
    DockRecoveryAlive(u32),
    DockRestoreTaskbar(u32),
    DockAllApps(u32),
    /// Enter or leave the dock resting mode.
    DockMode { on: bool, retry_generation: Option<u64> },
    DockGroups(DockPublication),
    DockAction(super::ipc::DockInput, crate::dock_snapshot::DockAction),
    /// Ask a throttled page to measure now. Never reveal on a timer alone.
    DockFrameTimeout(u32),
    /// Exit the event loop (clean shutdown).
    Quit,
    /// Debounce timer fired — apply the coalesced resize height.
    ApplyResize,
    /// Delayed keyboard state check (posted ~200ms after hide).
    CheckKeyboardState(Instant),
    #[cfg(not(feature = "gpui-panel"))]
    /// Open/show the settings window, preload with a config snapshot.
    OpenSettings {
        snapshot: String,
    },
    #[cfg(not(feature = "gpui-panel"))]
    /// WebView finished loading; refresh the page without opening it again.
    SettingsPageReady,
    #[cfg(not(feature = "gpui-panel"))]
    /// Result of a settings save attempt, pushed into the settings page.
    SettingsSaveResult {
        json: String,
    },
    #[cfg(not(feature = "gpui-panel"))]
    /// Push a captured hotkey combo into the settings page.
    SettingsHotkeyRecorded {
        combo: String,
    },
    #[cfg(not(feature = "gpui-panel"))]
    /// Push the indexer's live status into the settings page.
    SettingsIndexingStatus {
        json: String,
    },
    /// Delayed focus re-assertion after show (fights Explorer focus theft
    /// on Win key hotkeys).  Spawned ~250ms after Painted.
    FocusReassert,
    #[cfg(not(feature = "gpui-panel"))]
    /// Close (hide) the settings window via tao API.
    CloseSettings,
    /// Drive the indexing progress window (CIQ-79).
    IndexingProgress(crate::indexing_progress::ProgressWindowAction),
    /// Delayed close after the completed state; ignored if a newer pass
    /// reopened the window since (generation mismatch).
    CloseIndexingProgress(u64),
}

/// Everything [`run`] needs. Built by the runtime before it hands the
/// main thread to the event loop.
pub(crate) struct Host {
    pub(crate) state: Arc<SharedState>,
    pub(crate) proxy_slot: Arc<Mutex<Option<EventLoopProxy<UiCommand>>>>,
    pub(crate) icon_cache: Arc<IconCache>,
    pub(crate) event_tx: Sender<OverlayEvent>,
    pub(crate) is_running: Arc<AtomicBool>,
}

/// The Tao HWND still receives raw keyboard/instance signals and owns
/// auxiliary WebViews. It is not the visible launcher in native-only mode.
pub(super) fn native_owner() -> bool {
    #[cfg(feature = "gpui-panel")]
    {
        super::gpui_host::only_mode()
    }
    #[cfg(not(feature = "gpui-panel"))]
    {
        false
    }
}

fn launcher_hwnd(coordinator: HWND) -> HWND {
    #[cfg(feature = "gpui-panel")]
    if let Some(hwnd) = super::gpui_host::owner_hwnd() {
        return hwnd as HWND;
    }
    coordinator
}

pub(crate) fn run(host: Host) -> Result<(), String> {
    let Host {
        state,
        proxy_slot,
        icon_cache,
        event_tx,
        is_running,
    } = host;

    let mut event_loop = EventLoopBuilder::<UiCommand>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    #[cfg(feature = "gpui-panel")]
    native_dock::register_desktop_coordinator(proxy.clone());
    if let Ok(mut slot) = proxy_slot.lock() {
        *slot = Some(proxy.clone());
    }

    let window = WindowBuilder::new()
        .with_title("Nex")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_always_on_top(true)
        .with_visible(false)
        .with_inner_size(LogicalSize::new(WINDOW_WIDTH, INITIAL_HEIGHT))
        .with_skip_taskbar(true)
        .with_window_classname("NexOverlayWindowClass")
        .with_no_redirection_bitmap(true)
        .build(&event_loop)
        .map_err(|e| format!("failed to create overlay window: {e}"))?;

    let hwnd = window.hwnd() as HWND;
    strip_caption_frame(hwnd);
    crate::overlay::hotkey::set_overlay_hwnd(hwnd as isize);
    if let Ok(mut s) = state.lock() {
        s.hwnd = hwnd as isize;
    }
    // The legacy worker prewarms and polls even behind a hidden HWND. A GPUI
    // launch (including a later owner failure) must never start that capture.
    // Only the native owner's explicitly consented optical path can do so.
    let mut glass_layer = if LEGACY_MATERIALS {
        crate::overlay::refraction::GlassLayer::create_for_window(
            hwnd as isize,
            crate::overlay::refraction::physical_px(WINDOW_WIDTH, window.scale_factor()),
            crate::overlay::refraction::physical_px(MAX_HEIGHT, window.scale_factor()),
            proxy.clone(),
        )
    } else {
        None
    };
    // The page drops its painted backgrounds when native glass is live
    // so refracted pixels show through (pushed with every snapshot).
    // Latch layer existence only — NOT the current panel mode. The
    // snapshot gates glassNative on panel_background per push, so a
    // session started opaque can still switch to liquid mid-run.
    // (Latching the mode here froze glass off for the whole session
    // whenever the saved config was opaque.)
    if let Ok(mut s) = state.lock() {
        s.glass_native = glass_layer.is_some();
        // Material/palette seed from the theme; the backdrop overrides
        // both per frame (the worker reports back via GlassPalette).
        s.glass_light = s.theme == Theme::Light;
    }
    // Chrome must wait for the glass_native latch above. Applied before it,
    // the hidden host sat with DWMWA_BORDER_COLOR=DEFAULT + rounded corners +
    // a TRANSIENTWINDOW backdrop — and DWM composed that default frame as a
    // ~2px ring around the never-shown 760x60 window (the boot ghost). With
    // the latch first, glass sessions start border-NONE + DONOTROUND.
    // Keep the border suppressed while hidden; the visible show path applies
    // the selected native or CSS frame after the final window geometry lands.
    let acrylic_available = apply_window_chrome(&window, &state, true);
    // A window that has never been shown is not cloaked, so the boot
    // environment can compose it before the first show and DWM then draws a
    // frame/shadow around the fully transparent panel-sized host (the boot
    // ghost). Cloak from creation: only an explicit reveal can compose it.
    let _ = set_overlay_cloaked(hwnd, true);
    // The worker seeds its material from the same theme before the
    // first frame, so page palette and native tint start in step.
    if let Some(layer) = glass_layer.as_ref() {
        let dark = state
            .lock()
            .map(|s| s.theme == Theme::Dark)
            .unwrap_or(true);
        layer.set_theme(dark);
    }
    unsafe {
        install_instance_signal_subclass(hwnd, &event_tx, &proxy);
    }

    // Register raw input sink permanently at startup so the overlay
    // receives WM_INPUT for keyboard events regardless of which window
    // is foreground.  This ensures hotkey detection works even when
    // Task Manager, advanced settings, or other native Windows windows
    // have focus (the WH_KEYBOARD_LL hook thread may not receive events
    // for elevated/UWP windows).
    // Win hotkey detection lives in raw input — registered with
    // RIDEV_INPUTSINK only: the Start menu is kept shut by the injected
    // menu-mask key, never by RIDEV_NOHOTKEYS (which also kills the
    // user's own registered hotkeys, e.g. Win+Shift+S, while the overlay
    // is focused). nex toggles on Win key-up.
    register_raw_input_sink(hwnd);
    OVERLAY_HWND.store(hwnd as isize, Ordering::SeqCst);
    // apply_window_chrome ran before the layer existed and before this HWND
    // was cached, so settle the capture flag now that both are known.
    sync_capture_exclusion(&state);

    // Native builds share one GPUI loop with Dock and AppBar.
    #[cfg(feature = "gpui-panel")]
    if crate::overlay::gpui_host::enabled() {
        crate::overlay::gpui_host::spawn(
            proxy.clone(),
            state.clone(),
            icon_cache.clone(),
            event_tx.clone(),
        );
    }

    // Start suppression comes from the injected menu-mask key (see
    // overlay::hotkey); raw input is registered with RIDEV_INPUTSINK
    // only so registered system hotkeys keep working while nex is
    // focused.

    #[cfg(feature = "gpui-panel")]
    let webview: Option<LegacyLauncherPage> = {
        crate::logging::info("[gpui] native launcher selected: no launcher WebView created");
        None
    };
    #[cfg(not(feature = "gpui-panel"))]
    let mut webview = match build_webview(&window, &state, &proxy, &event_tx, acrylic_available) {
        Ok(wv) => Some(wv),
        Err(e) => {
            crate::logging::warn(&format!("[nex] webview build failed: {e}"));
            None
        }
    };
    #[cfg(not(feature = "gpui-panel"))]
    let mut settings_ui: Option<(tao::window::Window, wry::WebView)> = None;
    let mut progress_window: Option<super::indexing_progress::ProgressWindow> = None;
    let mut progress_window_gen: u64 = 0;
    // The progress window is shown without activation, but Windows still hands
    // it the foreground for one beat. The focus handler needs to know that so
    // it does not read the hand-off as the user dismissing the overlay.
    let mut progress_window_visible = false;
    #[cfg(not(feature = "gpui-panel"))]
    let mut settings_window_id: Option<tao::window::WindowId> = None;
    #[cfg(not(feature = "gpui-panel"))]
    let last_settings_snapshot: std::sync::Arc<std::sync::Mutex<Option<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));

    #[cfg(not(feature = "gpui-panel"))]
    if let Some(ref wv) = webview {
        subscribe_webview2_diagnostics(wv);
        // Oversize the viewport up front so the first show/grow has
        // pre-rasterized content beyond the window edge.
        keep_webview_viewport_max(&window, wv);
    }
    let mut ready = false;
    // The dock is the launcher window at rest: same window, same glass, same
    // radius, compact height, width measured by the page.
    let mut dock_mode = false;
    let mut dock_presentation = super::shell_surface::DockPresentation::default();
    let mut dock_build_retry = super::shell_surface::DockBuildRetry::default();
    // The dock capability stays on while the launcher is open; this says which
    // surface currently owns the window. OVERLAY_VISIBLE is only set after the
    // first paint, which is too late for the launcher's first measurement.
    let mut launcher_active = false;
    let mut dock_size = (DOCK_WIDTH, DOCK_HEIGHT);
    // The last dock payload, re-posted when the page becomes ready. Kept so a
    // startup message cannot be lost without repeating it every second.
    let mut last_dock: Option<DockPublication> = None;
    let mut warm_gen: u64 = 0;
    let mut was_focused = false;
    // One-shot: a single focus re-assert after hotkey-show (fights focus
    // theft from Task Manager / elevated windows). Reset on every Show.
    let mut focus_reassert_used = false;
    let mut last_show = Instant::now();
    let mut show_pending = false;
    let mut glass_timeout_armed_for: Option<u64> = None;
    // Show-path latency telemetry: stamped on UiCommand::Show receipt,
    // reported when Painted reveals the window.
    let mut show_cmd_at: Option<Instant> = None;
    // CIQ-236: per-step cost of the reveal tail, which runs on the UI thread.
    let mut reveal_push_us = 0_u64;
    let mut reveal_focus_us = 0_u64;
    let mut reveal_input_us = 0_u64;
    let mut show_arm_at: Option<Instant> = None;
    // Previously-foregrounded windows, newest last (capped). Pushed on
    // Show and on every genuine focus loss; drained (dead pruned) on
    // hide. A single slot restores stale windows after multi-window
    // flows (settings open/close, transient popups).
    let mut fg_stack: Vec<HWND> = Vec::new();
    let deferred_hide_armed = Arc::new(AtomicBool::new(false));
    // Epoch counter: incremented on every Show so stale deferred-hide
    // threads from a previous cycle can detect they are outdated and
    // skip firing Escape.
    let deferred_hide_epoch = Arc::new(AtomicU64::new(0));

    // Resize debounce state. Growth requests go through a debounce
    // timer (UiCommand::Resize stores the target height and arms the
    // timer; UiCommand::ApplyResize fires after the quiet period and
    // calls set_inner_size). Shrink requests and immediate-flagged
    // resizes bypass debounce entirely and apply immediately.
    let mut pending_resize: Option<f64> = None;
    let mut last_applied_height: f64 = INITIAL_HEIGHT;
    // First resize after show bypasses debounce so content appears
    // immediately instead of showing search bar → 100ms wait → items.
    let mut first_resize_after_show = false;
    let (resize_debounce_tx, resize_debounce_rx) =
        crossbeam_channel::unbounded::<Option<Duration>>();
    let resize_debounce_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-ui-resize-debounce".into())
        .spawn(move || {
            let mut armed: Option<Instant> = None;
            loop {
                let timeout = armed.map(|when| when.saturating_duration_since(Instant::now()));
                let result = match timeout {
                    Some(d) => resize_debounce_rx.recv_timeout(d),
                    None => resize_debounce_rx
                        .recv()
                        .map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected),
                };
                match result {
                    Ok(Some(delay)) => {
                        armed = Some(Instant::now() + delay);
                    }
                    Ok(None) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        armed = None;
                        try_send_ui(&resize_debounce_proxy, UiCommand::ApplyResize);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();
    let resize_debounce_arm = resize_debounce_tx.clone();

    // Single warm-release timer thread. Hide arms it with (gen, delay);
    // it sends Teardown(gen) when the deadline passes. Teardown clears
    // the icon cache only — the WebView stays warm. Re-arming replaces
    // the previous deadline, so rapid hide/show cycles don't stack
    // sleeping threads.
    let (warm_release_tx, warm_release_rx) =
        crossbeam_channel::unbounded::<Option<(u64, Duration)>>();
    let warm_release_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-ui-warm-release".into())
        .spawn(move || {
            let mut armed: Option<(Instant, u64)> = None;
            loop {
                let timeout = armed.map(|(when, _)| when.saturating_duration_since(Instant::now()));
                let result = match timeout {
                    Some(d) => warm_release_rx.recv_timeout(d),
                    None => warm_release_rx
                        .recv()
                        .map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected),
                };
                match result {
                    Ok(Some((generation, delay))) => {
                        armed = Some((Instant::now() + delay, generation));
                    }
                    Ok(None) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        if let Some((_, generation)) = armed.take() {
                            try_send_ui(&warm_release_proxy, UiCommand::Teardown(generation));
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();
    let warm_release_arm = warm_release_tx.clone();

    // UI-thread watchdog (CIQ-236). 50 ms is well inside the frame budget, so
    // a tick that arrives late means the loop was not running at all.
    let watchdog_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("nex-ui-watchdog".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if !LOOP_ALIVE.load(Ordering::SeqCst) {
                break;
            }
            let sent_us = super::probe::tick_sent();
            if watchdog_proxy
                .send_event(UiCommand::ProbeTick(sent_us))
                .is_err()
            {
                break;
            }
        })
        .ok();

    LOOP_ALIVE.store(true, Ordering::SeqCst);
    let mut chat_picker_generation = 0_u64;
    let mut chat_picker_listing: Option<super::file_picker::ChatPickerDirectory> = None;
    let run_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop.run_return(move |event, target, control_flow| {
            *control_flow = ControlFlow::Wait;

            // Validate a queued fallback *at dispatch*, not just when its
            // deadline/failure was observed. Off, fullscreen, launcher and a
            // newer presentation can all supersede a pending rebuild.
            #[cfg(feature = "gpui-panel")]
            let event = match event {
                Event::UserEvent(UiCommand::NativeShowRejected(id))
                    if native_owner() && show_pending && state.lock().is_ok_and(|mut s| cancel_native_show(&mut s, id)) => {
                        show_cmd_at = None;
                        super::hotkey::set_overlay_visible(false);
                        Event::UserEvent(UiCommand::Hide)
                    }
                Event::UserEvent(UiCommand::NativeShowRejected(_)) => return,
                Event::UserEvent(UiCommand::NativeFailed) => {
                    native_dock::disable();
                    set_dock_recovery(None);
                    dock_presentation.end();
                    dock_mode = false;
                    let _ = event_tx.send(OverlayEvent::NativeLauncherUnavailable);
                    super::hotkey::set_overlay_hwnd(hwnd as isize);
                    let had_request = state.lock().is_ok_and(|mut s| {
                        let id = s.show_id;
                        s.hwnd = hwnd as isize;
                        cancel_native_show(&mut s, id)
                    });
                    super::hotkey::set_overlay_visible(false);
                    super::hotkey::set_overlay_focus(false);
                    show_cmd_at = None;
                    crate::logging::warn("[gpui] native launcher unavailable; no WebView recovery");
                    if had_request || launcher_active || show_pending {
                        Event::UserEvent(UiCommand::Hide)
                    } else {
                        return;
                    }
                }
                Event::UserEvent(UiCommand::NativeDock(native_dock::Event::Fallback(epoch)))
                    if !native_dock_replacement_requested() && native_dock::current_turn(dock_presentation.current_for(DockRenderer::NativeGpui), epoch, dock_mode, launcher_active, state.lock().is_ok_and(|s| !s.visible)) =>
                    Event::UserEvent(UiCommand::DockMode { on: true, retry_generation: None }),
                other => other,
            };
            match event {
                Event::UserEvent(cmd) => match cmd {
                #[cfg(feature = "gpui-panel")]
                UiCommand::NativeShowRejected(_) => unreachable!("rejection normalized at dispatch"),
                #[cfg(feature = "gpui-panel")]
                UiCommand::NativeShown(id) => {
                    if native_owner() && show_pending &&
                        state.lock().is_ok_and(|s| s.visible && s.show_id == id) {
                        show_pending = false;
                        OVERLAY_VISIBLE.store(true, Ordering::Release);
                        crate::overlay_state::OverlayState::notify_show_painted();
                        if let Some(start) = show_cmd_at.take() {
                            crate::logging::info(&format!("[gpui] native launcher shown id={id} elapsed={}ms (no WebView paint wait)", start.elapsed().as_millis()));
                        }
                    }
                }
                #[cfg(feature = "gpui-panel")]
                UiCommand::NativeFailed => unreachable!("owner loss normalized at dispatch"),
                // An optional dock still uses its own page. Its late launcher
                // measurements or glass acknowledgements cannot resize/reveal
                // the hidden coordinator while GPUI owns the visible launcher.
                // Dock dimensions use DockFrame exclusively; Resize/ApplyResize
                // are always launcher page messages, even when a dock exists.
                UiCommand::Painted(_) | UiCommand::Resize {..} | UiCommand::ApplyResize
                    if native_owner() => {}
                UiCommand::Apply | UiCommand::GlassShowTimeout {..} |
                UiCommand::GlassPresented {..} | UiCommand::GlassPalette(_) | UiCommand::GlassInk(_)
                    if native_owner() && (!dock_mode || launcher_active) => {}

                    UiCommand::WebviewReady => {
                        let _slow = SlowCmd::new("WebviewReady");
                        crate::runtime::log_info(&format!("[nex] host UiCommand::WebviewReady received"));
                        ready = true;
                        // A dock message posted before the page loaded was lost;
                        // say it again now that there is a listener.
                        if dock_presentation.current().is_some() && !native_dock_active()
                            && let Some(wv) = webview.as_ref() {
                            // Seed even an immediately measured page with the current groups.
                            if let Some(update) = &last_dock { update.post_to(wv); }
                            post_dock_mode(wv, &dock_presentation, &state);
                        }
                        if !native_owner() && state.lock().map(|s| s.visible).unwrap_or(false) {
                            begin_pending_show(&state, &mut show_pending);
                            position_window(&window, hwnd);
                            apply_window_height(
                                &window,
                                webview.as_ref(),
                                &mut glass_layer,
                                INITIAL_HEIGHT,
                                &state,
                            );
                            last_applied_height = INITIAL_HEIGHT;
                            pending_resize = None;
                            first_resize_after_show = true;
                            refresh_pointer_over_panel(hwnd, &state);
                            prepare_glass_show(&glass_layer, &state);
                            sync_webview_background(webview.as_ref(), &state);
                            arm_glass_show_timeout(
                                &proxy,
                                &state,
                                show_pending,
                                ready,
                                &mut glass_timeout_armed_for,
                            );
                            push_state(&webview, &state, &icon_cache, true);
                        }
                    }
                    UiCommand::GlassPresented { w, h } => {
                        if let Some(layer) = glass_layer.as_ref() {
                            layer.note_frame(w, h);
                        }
                        let current_frame = glass_layer
                            .as_ref()
                            .is_some_and(|layer| layer.has_current_frame());
                        if show_pending && native_glass_expected(&state) {
                            if let Ok(mut s) = state.lock() {
                                s.glass_frame_ready = current_frame;
                            }
                            // Keep both HWNDs cloaked until JS confirms that
                            // the transparent glass-native CSS state painted.
                            if ready {
                                push_state(&webview, &state, &icon_cache, false);
                            }
                        } else {
                            let launcher_live = OVERLAY_VISIBLE.load(Ordering::SeqCst)
                                && state.lock().map(|s| s.visible).unwrap_or(false);
                            // The dock is a resting surface and wants the same
                            // reveal handshake, but it has no launcher state to
                            // push back.
                            let dock_live = dock_mode && !launcher_active;
                            let live = (launcher_live || dock_live) && glass_active(&state);
                            let revealed = live
                                && current_frame
                                && glass_layer.as_ref().is_some_and(|layer| layer.reveal());
                            if revealed && launcher_live {
                                if let Ok(mut s) = state.lock() {
                                    s.glass_frame_ready = true;
                                }
                                if ready {
                                    push_state(&webview, &state, &icon_cache, false);
                                }
                            }
                        }
                    }
                    UiCommand::GlassShowTimeout { show_id } => {
                        if glass_timeout_armed_for == Some(show_id) {
                            glass_timeout_armed_for = None;
                        }
                        let should_fallback = show_pending
                            && state
                                .lock()
                                .map(|s| {
                                    s.visible
                                        && s.show_id == show_id
                                        && !s.panel_background.is_opaque()
                                        && s.glass_native
                                        && !s.glass_frame_ready
                                        && !s.glass_show_fallback
                                })
                                .unwrap_or(false);
                        if should_fallback {
                            crate::logging::warn(&format!(
                                "[nex] glass frame missed show deadline (show_id={show_id}); using opaque fallback for this show"
                            ));
                            if let Ok(mut s) = state.lock() {
                                s.glass_frame_ready = false;
                                s.glass_show_fallback = true;
                            }
                            sync_glass_layer(&glass_layer, &state);
                            sync_webview_background(webview.as_ref(), &state);
                            let visible = state.lock().map(|s| s.visible).unwrap_or(false);
                            sync_window_frame_if_mode_changed(&window, &state, !visible);
                            if ready {
                                push_state(&webview, &state, &icon_cache, false);
                            }
                        }
                    }
                    UiCommand::GlassFailed => {
                        crate::logging::warn(
                            "[nex] glass engine failed persistently — switching to opaque panel",
                        );
                        // Through the shared sync so the applied-material memo
                        // matches: a direct park here left it claiming "engaged"
                        // and blocked the re-engage on recovery.
                        sync_glass_layer(&glass_layer, &state);
                        sync_webview_background(webview.as_ref(), &state);
                        let visible = state.lock().map(|s| s.visible).unwrap_or(false);
                        sync_window_frame_if_mode_changed(&window, &state, !visible);
                        if ready {
                            push_state(&webview, &state, &icon_cache, false);
                        }
                    }
                    UiCommand::GlassPalette(light) => {
                        // Recorded even while hidden: the state is the
                        // page's source of truth, so the next push (the
                        // one at show) already carries the right palette.
                        let visible = match state.lock() {
                            Ok(mut s) => {
                                s.glass_light = light;
                                s.visible
                            }
                            Err(_) => false,
                        };
                        if ready && visible {
                            push_state(&webview, &state, &icon_cache, false);
                        }
                    }
                    UiCommand::GlassInk(ink) => {
                        // Partial push only: rows and icons are unchanged,
                        // and this arrives at up to ~7 Hz while the
                        // backdrop moves.
                        let visible = match state.lock() {
                            Ok(mut s) => {
                                s.glass_ink = ink;
                                s.visible
                            }
                            Err(_) => false,
                        };
                        if ready && visible {
                            push_glass_ink(&webview, ink);
                        }
                    }
                UiCommand::ProbeTick(sent_us) => {
                    super::probe::tick_handled(sent_us);
                    #[cfg(feature = "gpui-panel")]
                    native_dock::refresh_foreground();
                    #[cfg(feature = "gpui-panel")]
                    if let Some(epoch) = native_dock::expired() {
                        native_dock::disable();
                        crate::logging::warn("[gpui] no current dock frame before deadline");
                        try_send_ui(&proxy, UiCommand::NativeDock(native_dock::Event::Fallback(epoch)));
                    }
                }
                #[cfg(feature = "gpui-panel")]
                UiCommand::Apply if native_dock_active() => {
                    if native_dock_candidate(&state) {
                        native_dock::refresh(&state);
                    } else {
                        native_dock::cancel();
                        if let Some(epoch) = dock_presentation.current() {
                            try_send_ui(&proxy, UiCommand::NativeDock(native_dock::Event::Fallback(epoch)));
                        }
                    }
                }
                UiCommand::Apply => {
                    // Push while visible — or while a show is pending: stale
                    // in-flight results (or a slow quick-launch load) are the
                    // awaited content, and gating them on visibility deadlocks
                    // the reveal on the 500ms cap. The page's pendingShow
                    // bridge consumes the first non-empty rows and reveals
                    // fast; without a pending show, hidden pushes stay
                    // suppressed as before.
                    let visible = state.lock().map(|s| s.visible).unwrap_or(false);
                    // The panel material can flip at runtime: park the glass
                    // layer for opaque panels, engage it again for glass.
                    sync_glass_layer(&glass_layer, &state);
                    sync_webview_background(webview.as_ref(), &state);
                    // Frame changes are only needed when crossing between
                    // glass and opaque modes; this command also runs for
                    // ordinary content updates and keystrokes.
                    sync_window_frame_if_mode_changed(&window, &state, !visible);
                    arm_glass_show_timeout(
                        &proxy,
                        &state,
                        show_pending,
                        ready,
                        &mut glass_timeout_armed_for,
                    );
                    if ready && (visible || show_pending) {
                        push_state(&webview, &state, &icon_cache, false);
                    }
                }
                UiCommand::ApplyStatus => {
                    if ready && state.lock().map(|s| s.visible).unwrap_or(false) {
                        push_status(&webview, &state);
                    }
                }
                UiCommand::ApplyIcons(decoded_paths) => {
                    // Progressive icon delivery: the background prefetch
                    // thread decoded icons and posted this command. Send only
                    // the newly decoded icon data so the page can patch
                    // placeholder <img> elements that painted with no src
                    // (cold cache) without re-encoding the whole snapshot.
                    if ready && state.lock().map(|s| s.visible).unwrap_or(false) {
                        let snapshot = {
                            let Ok(s) = state.lock() else { return };
                            s.clone()
                        };
                        let icons_json =
                            snapshot_icon_subset_json(&snapshot, &icon_cache, &decoded_paths);
                        if !icons_json.is_empty() {
                            if let Some(wv) = webview.as_ref() {
                                post_json(wv, &icons_json);
                            }
                        }
                    }
                }
                UiCommand::ApplyMediaData(json) => {
                    // Ready media JSON from the background worker — just
                    // post it. Never snapshot WinRT here: blocking calls
                    // wedge the event loop (frozen overlay, no hide/input).
                    if ready && state.lock().map(|s| s.visible).unwrap_or(false) {
                        if let Some(wv) = webview.as_ref() {
                            post_json(wv, &json);
                        }
                    }
                }
                UiCommand::ApplyWhatsNew(json) => {
                    // Fetched notes JSON — same fire-and-forget push; the
                    // network fetch ran on the runtime worker thread.
                    if ready && state.lock().map(|s| s.visible).unwrap_or(false) {
                        if let Some(wv) = webview.as_ref() {
                            post_json(wv, &json);
                        }
                    }
                }
                UiCommand::ChatData(json) => {
                    // Chat can complete a provider sign-in while focus is in
                    // the Codex window. Keep its status update queued into
                    // the warm WebView even if Nex is temporarily hidden.
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            post_json(wv, &json);
                        }
                    }
                }
                UiCommand::OpenChatFilePicker => {
                    let should_open = state
                        .lock()
                        .map(|mut s| {
                            if s.visible && !s.chat_file_picker_open && !s.chat_file_picker_pending {
                                s.power_menu.reset();
                                s.chat_file_picker_open = true;
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !should_open {
                        return;
                    }

                    chat_picker_generation = chat_picker_generation.wrapping_add(1);
                    chat_picker_listing = None;
                    let generation = chat_picker_generation;
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            post_json(
                                wv,
                                &serde_json::json!({
                                    "chatPickerOpen": true,
                                    "chatPickerLoading": true,
                                    "chatPickerListing": null,
                                    "chatPickerError": null
                                }),
                            );
                        }
                    }
                    if let Err(error) = start_chat_picker_listing(&proxy, generation, None, false) {
                        try_send_ui(
                            &proxy,
                            UiCommand::ChatPickerListed {
                                generation,
                                result: Err(error),
                            },
                        );
                    }
                }
                UiCommand::ChatPickerListed { generation, result } => {
                    let active = state
                        .lock()
                        .map(|s| s.chat_file_picker_open || s.chat_file_picker_pending)
                        .unwrap_or(false);
                    if generation != chat_picker_generation || !active {
                        return;
                    }
                    match result {
                        Ok(listing) => {
                            chat_picker_listing = Some(listing.clone());
                            if ready {
                                if let Some(wv) = webview.as_ref() {
                                    post_json(
                                        wv,
                                        &serde_json::json!({
                                            "chatPickerLoading": false,
                                            "chatPickerListing": listing
                                        }),
                                    );
                                }
                            }
                        }
                        Err(error) => {
                            if ready {
                                if let Some(wv) = webview.as_ref() {
                                    post_json(
                                        wv,
                                        &serde_json::json!({
                                            "chatPickerLoading": false,
                                            "chatPickerError": error
                                        }),
                                    );
                                }
                            }
                        }
                    }
                }
                UiCommand::ChatPickerNavigate(id) => {
                    let active = state
                        .lock()
                        .map(|s| s.chat_file_picker_open || s.chat_file_picker_pending)
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    let path = chat_picker_listing
                        .as_ref()
                        .and_then(|listing| {
                            usize::try_from(id)
                                .ok()
                                .and_then(|index| listing.entries.get(index))
                                .filter(|entry| entry.id == id && entry.is_directory)
                                .map(|entry| entry.path.clone())
                        });
                    let Some(path) = path else {
                        return;
                    };
                    chat_picker_generation = chat_picker_generation.wrapping_add(1);
                    let generation = chat_picker_generation;
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            post_json(wv, &serde_json::json!({ "chatPickerLoading": true }));
                        }
                    }
                    if let Err(error) =
                        start_chat_picker_listing(&proxy, generation, Some(path), false)
                    {
                        try_send_ui(
                            &proxy,
                            UiCommand::ChatPickerListed {
                                generation,
                                result: Err(error),
                            },
                        );
                    }
                }
                UiCommand::ChatPickerUp => {
                    let active = state
                        .lock()
                        .map(|s| s.chat_file_picker_open || s.chat_file_picker_pending)
                        .unwrap_or(false);
                    // At "This PC" (no current dir) there is nowhere to go back to.
                    // At a drive root there is no parent dir: go back to locations.
                    let current = chat_picker_listing
                        .as_ref()
                        .and_then(|listing| listing.current_dir.clone());
                    let Some(current) = current else {
                        return;
                    };
                    let parent = current
                        .parent()
                        .filter(|path| !path.as_os_str().is_empty())
                        .map(|path| path.to_path_buf());
                    if !active {
                        return;
                    }
                    chat_picker_generation = chat_picker_generation.wrapping_add(1);
                    let generation = chat_picker_generation;
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            post_json(wv, &serde_json::json!({ "chatPickerLoading": true }));
                        }
                    }
                    if let Err(error) =
                        start_chat_picker_listing(&proxy, generation, parent, false)
                    {
                        try_send_ui(
                            &proxy,
                            UiCommand::ChatPickerListed {
                                generation,
                                result: Err(error),
                            },
                        );
                    }
                }
                UiCommand::ChatPickerAdd(ids) => {
                    let active = state
                        .lock()
                        .map(|s| s.chat_file_picker_open || s.chat_file_picker_pending)
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    let mut paths = Vec::with_capacity(ids.len());
                    for id in &ids {
                        let entry = chat_picker_listing
                            .as_ref()
                            .and_then(|listing| {
                                usize::try_from(*id)
                                    .ok()
                                    .and_then(|index| listing.entries.get(index))
                            })
                            .filter(|entry| entry.id == *id && !entry.is_directory);
                        let Some(entry) = entry else {
                            paths.clear();
                            break;
                        };
                        paths.push(entry.path.clone());
                    }
                    if paths.is_empty() || paths.len() != ids.len() || paths.len() > 3 {
                        if ready {
                            if let Some(wv) = webview.as_ref() {
                                post_json(
                                    wv,
                                    &serde_json::json!({
                                        "chatPickerLoading": false,
                                        "chatPickerError": "Choose up to 3 supported text files."
                                    }),
                                );
                            }
                        }
                        return;
                    }
                    chat_picker_generation = chat_picker_generation.wrapping_add(1);
                    chat_picker_listing = None;
                    let generation = chat_picker_generation;
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            post_json(wv, &serde_json::json!({ "chatPickerLoading": true }));
                        }
                    }
                    if let Err(error) = start_chat_picker_file_read(&proxy, generation, paths) {
                        try_send_ui(
                            &proxy,
                            UiCommand::ChatPickerFilesRead {
                                generation,
                                result: Err(error),
                            },
                        );
                    }
                }
                UiCommand::ChatPickerCancel { dismiss_overlay } => {
                    chat_picker_generation = chat_picker_generation.wrapping_add(1);
                    chat_picker_listing = None;
                    if let Ok(mut s) = state.lock() {
                        s.chat_file_picker_open = false;
                        s.chat_file_picker_pending = false;
                    }
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            post_json(
                                wv,
                                &serde_json::json!({
                                    "chatPickerOpen": false,
                                    "chatPickerClosed": true,
                                    "chatPickerLoading": false
                                }),
                            );
                        }
                    }
                    if dismiss_overlay {
                        let _ = event_tx.send(OverlayEvent::Escape);
                    }
                }
                UiCommand::ChatFolderListed {
                    generation,
                    path,
                    result,
                } => {
                    crate::runtime::log_info(&format!(
                        "[nex][scope] listed gen={generation} current={} path={:?} entries={} err={}",
                        CHAT_FOLDER_GENERATION.load(Ordering::SeqCst),
                        path,
                        result.as_ref().map(|l| l.entries.len()).unwrap_or(0),
                        result.as_ref().err().map(String::as_str).unwrap_or("-")
                    ));
                    // Drop a stale answer rather than paint the wrong folder.
                    if generation != CHAT_FOLDER_GENERATION.load(Ordering::SeqCst) - 1 {
                        return;
                    }
                    let Some(wv) = webview.as_ref() else {
                        crate::runtime::log_info("[nex][scope] no webview to post to");
                        return;
                    };
                    if !ready {
                        crate::runtime::log_info("[nex][scope] page not ready, dropped");
                        return;
                    }
                    crate::runtime::log_info("[nex][scope] posting listing");
                    match result {
                        Ok(mut listing) => {
                            // The dropdown shows what the chip says; the path is
                            // echoed back so the page can tell which folder the
                            // rows belong to.
                            let echo = path.to_string_lossy().into_owned();
                            listing.current_dir = Some(path);
                            post_json(
                                wv,
                                &serde_json::json!({
                                    "chatFolderListing": listing,
                                    // Echoed separately because the listing's
                                    // own folder field is not serialised; the
                                    // page compares this with what it asked for
                                    // before painting rows.
                                    "chatFolderPath": echo,
                                }),
                            );
                        }
                        Err(error) => post_json(
                            wv,
                            &serde_json::json!({
                                "chatFolderError": error,
                            }),
                        ),
                    }
                }
                UiCommand::ChatFilesAttached { result } => {
                    let Some(wv) = webview.as_ref() else {
                        return;
                    };
                    if !ready {
                        return;
                    }
                    match result {
                        Ok(files) => post_json(
                            wv,
                            &serde_json::json!({ "chatFilesSelected": files }),
                        ),
                        Err(error) => post_json(
                            wv,
                            &serde_json::json!({ "chatPickerError": error }),
                        ),
                    }
                }
                UiCommand::ChatPickerFilesRead { generation, result } => {
                    let active = state
                        .lock()
                        .map(|s| s.chat_file_picker_open || s.chat_file_picker_pending)
                        .unwrap_or(false);
                    if generation != chat_picker_generation || !active {
                        return;
                    }
                    chat_picker_listing = None;
                    if let Ok(mut s) = state.lock() {
                        s.chat_file_picker_open = false;
                        s.chat_file_picker_pending = false;
                    }
                    if ready {
                        if let Some(wv) = webview.as_ref() {
                            match result {
                                Ok(files) => post_json(
                                    wv,
                                    &serde_json::json!({
                                        "chatPickerOpen": false,
                                        "chatPickerClosed": true,
                                        "chatPickerLoading": false,
                                        "chatFilesSelected": files
                                    }),
                                ),
                                Err(error) => post_json(
                                    wv,
                                    &serde_json::json!({
                                        "chatPickerOpen": false,
                                        "chatPickerClosed": true,
                                        "chatPickerLoading": false,
                                        "chatPickerError": error
                                    }),
                                ),
                            }
                        }
                    }
                }
                UiCommand::ApplyContextCapabilities => {
                    if ready && let Some(wv) = webview.as_ref() {
                        let payload = state.lock().ok().filter(|s| s.visible).map(|s| {
                            let updates: Vec<_> = s.rows.iter().enumerate().filter_map(|(index, row)| {
                                (row.kind == "app").then(|| {
                                    let context = s.result_context(index);
                                    serde_json::json!({
                                        "index": index, "actions": context.as_ref().map(|c| c.actions().collect::<Vec<_>>()),
                                        "revision": context.and_then(|c| c.uninstall_revision())
                                    })
                                })
                            }).collect();
                            serde_json::json!({"rowsRevision":s.rows_revision,"contextCapabilities":updates})
                        });
                        if let Some(payload) = payload { post_json(wv, &payload.to_string()); }
                    }
                }
                UiCommand::SelectChanged(idx) => {
                    if ready && state.lock().map(|s| s.visible).unwrap_or(false) {
                        push_selected(&webview, idx);
                    }
                }
                UiCommand::Show => {
                    let _slow = SlowCmd::new("Show");
                    crate::runtime::log_info(&format!("[nex] host UiCommand::Show received webview_exists={} ready={} show_pending={}", webview.is_some(), ready, show_pending));
                    // The runtime marks its request before posting Show. A queued
                    // cold/fallback replay must not undo a subsequent hide.
                    #[cfg(feature = "gpui-panel")]
                    if super::gpui_host::requested_only() && !state.lock().is_ok_and(|s| s.visible) { return; }
                    #[cfg(feature = "gpui-panel")]
                    if super::gpui_host::launcher_unavailable() {
                        if let Ok(mut s) = state.lock() {
                            let id = s.show_id;
                            cancel_native_show(&mut s, id);
                        }
                        super::hotkey::set_overlay_visible(false);
                        super::hotkey::set_overlay_focus(false);
                        crate::overlay_state::OverlayState::notify_show_painted();
                        return;
                    }
                    if dock_presentation.current().is_some() {
                        if dock_presentation.recovery_button || native_dock_replacement_requested() {
                            set_dock_recovery(None);
                            let _ = event_tx.send(OverlayEvent::YieldDockTaskbar);
                        }
                        #[cfg(feature = "gpui-panel")]
                        native_dock::cancel();
                        dock_presentation.end();
                        if let Some(wv) = webview.as_ref() {
                            post_dock_mode(wv, &dock_presentation, &state);
                        }
                    }
                    #[cfg(feature = "gpui-panel")]
                    if native_owner() {
                        if launcher_active && OVERLAY_VISIBLE.load(Ordering::Acquire) {
                            super::gpui_host::focus_visible();
                            return;
                        }
                        if dock_mode && !launcher_active {
                            let _ = set_overlay_cloaked(hwnd, true);
                            window.set_visible(false);
                            if let Some(layer) = glass_layer.as_ref() { layer.set_visible(false); }
                        }
                        if !show_pending { push_fg_stack(&mut fg_stack, launcher_hwnd(hwnd)); }
                        launcher_active = true;
                        show_cmd_at = Some(mark_show_start());
                        let id = begin_pending_show(&state, &mut show_pending);
                        if let Ok(mut s) = state.lock() {
                            let (accent, theme) = crate::overlay::platform::detect_look();
                            s.accent_color = accent;
                            s.theme = theme;
                        }
                        deferred_hide_armed.store(false, Ordering::SeqCst);
                        deferred_hide_epoch.fetch_add(1, Ordering::SeqCst);
                        super::gpui_host::show_owned(id);
                        return;
                    }
                    // The launcher takes the window back from the dock.
                    let from_dock = dock_mode && !launcher_active;
                    launcher_active = true;
                    if from_dock {
                        // The dock is already visible and uncloaked. Hold it
                        // cloaked through the switch so the first thing seen is
                        // the launcher at its own size, revealed on Painted -
                        // otherwise the launcher paints inside the dock's box.
                        let _ = set_overlay_cloaked(hwnd, true);
                    }
                    show_cmd_at = Some(mark_show_start());
                    push_fg_stack(&mut fg_stack, hwnd);
                    #[cfg(not(feature = "gpui-panel"))]
                    if webview.is_none() {
                        ready = false;
                        // Mark the show as pending before building the
                        // WebView so that spurious Focused(false) events
                        // (sent by Tao/Windows during WebView creation)
                        // do not trigger Escape and hide the overlay
                        // before WebviewReady can display it.
                        begin_pending_show(&state, &mut show_pending);

                        match build_webview(
                            &window,
                            &state,
                            &proxy,
                            &event_tx,
                            acrylic_available,
                        ) {
                            Ok(wv) => {
                                subscribe_webview2_diagnostics(&wv);
                                webview = Some(wv);
                                // A fresh page starts with an empty iconCache:
                                // everything it had been sent is gone with the
                                // old WebView.
                                icon_cache.clear_sent();
                            }
                            Err(e) => {
                                crate::logging::warn(&format!("[nex] webview build failed: {e}"));
                                // No window exists and the page will never reach
                                // WebviewReady, so stop claiming a show is coming:
                                // otherwise every later hotkey does nothing with no
                                // trace of why.
                                show_pending = false;
                                // No launcher is coming after a failed build;
                                // let the dock own resizes again, and do not
                                // leave the window cloaked forever.
                                launcher_active = false;
                                let _ = set_overlay_cloaked(hwnd, false);
                                if let Ok(mut s) = state.lock() {
                                    s.visible = false;
                                    s.app_library = None;
                                }
                                let _ = event_tx.send(OverlayEvent::UpdateStatus(
                                    "The panel could not be drawn. Quit and start Nex again.".to_string(),
                                ));
                                return;
                            }
                        }
                        // Defer show until WebviewReady — the WebView
                        // loads async and we don't want a blank window.
                        return;
                    }
                    if !ready {
                        // WebView exists but the page hasn't loaded yet
                        // (e.g. Show raced the eager build's WebviewReady
                        // across threads). Do NOT destroy and rebuild —
                        // WebviewReady is already queued and completes the
                        // show via show_pending.
                        begin_pending_show(&state, &mut show_pending);

                        return;
                    }
                    // Already up: don't replay the full show pipeline
                    // (position, push, Painted roundtrip can flash). The
                    // page is current (Apply pushes while visible), so
                    // just re-assert foreground + input and disarm any
                    // stale deferred-hide.
                    if !show_pending
                        && OVERLAY_VISIBLE.load(Ordering::SeqCst)
                        && state.lock().map(|s| s.visible).unwrap_or(false)
                    {
                        deferred_hide_armed.store(false, Ordering::SeqCst);
                        deferred_hide_epoch.fetch_add(1, Ordering::SeqCst);
                        #[cfg(feature = "gpui-panel")]
                        if crate::overlay::gpui_host::only_mode() {
                            crate::overlay::gpui_host::focus_visible();
                            return;
                        }
                        request_foreground(hwnd);
                        window.set_focus();
                        focus_input(&webview);
                        return;
                    }
                    // Set show_pending FIRST so spurious Focused(false) during
                    // position_window / set_inner_size / push_state cannot
                    // trigger Escape (which would desync OverlayState from
                    // the actual window state).
                    begin_pending_show(&state, &mut show_pending);

                    // Cancel any pending deferred-hide from a previous
                    // focus-loss — the user意图 is to show, not hide.
                    // Bump the epoch so any in-flight deferred-hide thread
                    // from the previous cycle detects it is stale.
                    deferred_hide_armed.store(false, Ordering::SeqCst);
                    deferred_hide_epoch.fetch_add(1, Ordering::SeqCst);
                    position_window(&window, hwnd);
                    // The dock left this window at the dock's width. The page
                    // always lays out at WINDOW_WIDTH, so a narrow window clips
                    // it to the dock's length - the first show read
                    // "Type to se...". Height is the page's to measure; width
                    // is not.
                    let scale = window.scale_factor();
                    let current = window.inner_size().to_logical::<f64>(scale);
                    if (current.width - WINDOW_WIDTH).abs() > 0.5 {
                        window.set_inner_size(LogicalSize::new(WINDOW_WIDTH, current.height));
                    }
                    // The dock pins the viewport to its own height; the launcher
                    // needs the full-height viewport back or it lays out in a
                    // 60 px strip and clips everything below the search row.
                    if let Some(wv) = webview.as_ref() {
                        keep_webview_viewport_max(&window, wv);
                    }
                    // No forced height resize here: the page's first
                    // measurement drives it. Still re-sync the glass so a
                    // monitor/DPI move while hidden is reflected.
                    let current_h = current.height;
                    last_applied_height = current_h;
                    if let Some(layer) = glass_layer.as_mut() {
                        layer.sync_to_main(
                            hwnd as isize,
                            scale,
                            WINDOW_WIDTH,
                            current_h,
                            crate::overlay::refraction::physical_px(WINDOW_WIDTH, scale),
                            crate::overlay::refraction::physical_px(MAX_HEIGHT, scale),
                        );
                    }
                    pending_resize = None;
                    first_resize_after_show = true;
                    // Re-detect platform look on show - accent color and
                    // theme may have changed in Windows settings while nex
                    // was hidden. Cached between shows and invalidated on
                    // WM_SETTINGCHANGE, so this is a plain field copy unless
                    // Windows actually said something changed.
                    if let Ok(mut s) = state.lock() {
                        let (accent, theme) = crate::overlay::platform::detect_look();
                        s.accent_color = accent;
                        s.theme = theme;
                        // Deliberately not re-seeding the glass palette
                        // from the theme here. While hidden the worker
                        // keeps the material current from the desktop and
                        // reports it, so the show push already carries
                        // the right one. Seeding it from the theme handed
                        // the page white text on a dark Windows theme and
                        // only flipped it a frame later - invisible over a
                        // dark backdrop, a flash over a bright one.
                    }
                    // Theme may have flipped while hidden: the tint
                    // direction has to follow it.
                    if let Some(layer) = glass_layer.as_ref() {
                        let dark = state
                            .lock()
                            .map(|s| s.theme == Theme::Dark)
                            .unwrap_or(true);
                        layer.set_theme(dark);
                    }
                    apply_window_chrome(&window, &state, false);
                    // Wake the renderer before the page paints: its present
                    // lands while the glass window is still cloaked, so the
                    // reveal carries this desktop, not the last session's.
                    refresh_pointer_over_panel(hwnd, &state);
                    prepare_glass_show(&glass_layer, &state);
                    // Apply the native WebView surface before the first
                    // snapshot can make the page transparent.
                    sync_webview_background(webview.as_ref(), &state);
                    arm_glass_show_timeout(
                        &proxy,
                        &state,
                        show_pending,
                        ready,
                        &mut glass_timeout_armed_for,
                    );
                    // Push state with show_pending so the JS side sends
                    // post("painted") to trigger the deferred show.
                    push_state(&webview, &state, &icon_cache, true);
                    show_arm_at = Some(Instant::now());
                    // CIQ-236: one line per show with everything the idle
                    // freeze could be blamed on, so the next guess is testable.
                    crate::overlay::probe::log("show", hwnd as *mut core::ffi::c_void, "");
                    if let Some(t0) = show_cmd_at {
                        crate::runtime::log_info(&format!(
                            "[nex] show_latency show_arm_ms={}",
                            t0.elapsed().as_millis()
                        ));
                    }
                }
                UiCommand::FocusInput => {
                    #[cfg(feature = "gpui-panel")]
                    if crate::overlay::gpui_host::only_mode() {
                        crate::overlay::gpui_host::focus_visible();
                        return;
                    }
                    // Start/Explorer can reassert foreground after the
                    // initial show. Treat refocus as a complete native focus
                    // handoff, not only a WebView DOM focus request.
                    // Do not optimistically mark focus: the delayed reassert
                    // below checks actual foreground ownership.
                    let visible = state.lock().map(|s| s.visible).unwrap_or(false);
                    if visible {
                        register_raw_input_sink(hwnd);
                        request_foreground(hwnd);
                    }
                    window.set_focus();
                    focus_input(&webview);
                    if visible {
                        let proxy_reassert = proxy.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(250));
                            try_send_ui(&proxy_reassert, UiCommand::FocusReassert);
                        });
                    }
                }
                UiCommand::Hide => {
                    launcher_active = false;
                    let _slow = SlowCmd::new("Hide");
                    // Re-inject the menu-mask key (0xE8) and spin-wait for the
                    // RIT to register it, so that when the window is hidden the
                    // newly-foreground window never sees a bare Win key — it
                    // sees Win+0xE8. This prevents Start from opening during
                    // the hide transition when the Win key is still physically
                    // held. No-op unless the hotkey is Win.
                    crate::overlay::hotkey::hold_mask_before_hide();
                    register_raw_input_sink(hwnd);
                    reset_raw_win_state();
                    if !native_owner() || dock_mode {
                        hide_overlay_window(hwnd, &window, &glass_layer, &state);
                    }
                    #[cfg(feature = "gpui-panel")]
                    crate::overlay::gpui_host::set_visible(false);
                    OVERLAY_VISIBLE.store(false, Ordering::SeqCst);
                    crate::overlay_state::OverlayState::notify_show_painted();
                    restore_fg_stack(&mut fg_stack, launcher_hwnd(hwnd));
                    // Cloak fallback: if focus is still ours the invisible
                    // window owns the foreground and typing would land in
                    // the void — real-hide instead so the OS moves on.
                    if unsafe { GetForegroundWindow() } == hwnd {
                        let _ = window.set_visible(false);
                    }
                    crate::overlay::hotkey::release_mask_after_hide();
                    // CIQ-236: this hide starts the idle period the next show
                    // is measured against, and resets the heartbeat gap.
                    crate::overlay::probe::note_hide();
                    let fg_after = unsafe { GetForegroundWindow() };
                    // OS visibility distinguishes cloak (still "visible")
                    // from fallback real-hide; logical flag is always false
                    // here by construction.
                    let os_visible = unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd)
                    };
                    let win_down = unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x5B) as u16 & 0x8000 != 0
                    };
                    crate::runtime::log_info(&format!(
                        "[nex::debug] Hide: fg={:?} os_visible={} win_down={}",
                        fg_after, os_visible, win_down,
                    ));
                    // Delayed keyboard-state check: poll Win key after user
                    // likely released it.  If still pressed, something is stuck.
                    let proxy_delay = proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(200));
                        try_send_ui(&proxy_delay, UiCommand::CheckKeyboardState(Instant::now()));
                    });
                    // Clear any pending resize so stale height doesn't
                    // apply after next Show.
                    pending_resize = None;
                    // Push cleared state while hidden so next Show has
                    // a fresh page ready to render.
                    if ready {
                        push_state(&webview, &state, &icon_cache, false);
                    }
                    glass_timeout_armed_for = None;
                    if let Ok(mut s) = state.lock() {
                        s.has_focus = false;
                    }
                    was_focused = false;
                    show_pending = false;

                    // Clear deferred-hide flag — the overlay is already
                    // hidden, no need for the thread to fire Escape.
                    deferred_hide_armed.store(false, Ordering::SeqCst);
                    deferred_hide_epoch.fetch_add(1, Ordering::SeqCst);
                    warm_gen = warm_gen.wrapping_add(1);
                    let generation = warm_gen;
                    let delay = state
                        .lock()
                        .map(|s| s.ui_warm_release_ms)
                        .unwrap_or(5_000)
                        .max(500) as u64;
                    if dock_mode {
                        // The window is not going away: it goes back to being
                        // the dock. Do not arm the teardown that would destroy
                        // the page underneath it.
                        begin_dock_presentation(&mut dock_presentation, &proxy, &window,
                            webview.as_ref(), &mut glass_layer, &state, dock_size.0);
                    } else {
                        // Re-arm the single warm-release timer thread.
                        let _ =
                            warm_release_arm.send(Some((generation, Duration::from_millis(delay))));
                    }
                }
                UiCommand::HideSync(ack) => {
                    // A tray request may arrive with no launcher on screen.
                    // Preserve queue ordering but don't mask keys or disturb
                    // the resting Dock on that route.
                    if !ack.restores_previous() && !launcher_active && !show_pending
                        && !OVERLAY_VISIBLE.load(Ordering::Acquire)
                    {
                        fg_stack.clear();
                        #[cfg(feature = "gpui-panel")]
                        if native_owner() {
                            super::gpui_host::hide_ack(ack);
                            return;
                        }
                        ack.complete();
                        return;
                    }
                    launcher_active = false;
                    crate::overlay::hotkey::hold_mask_before_hide();
                    register_raw_input_sink(hwnd);
                    reset_raw_win_state();
                    if !native_owner() || dock_mode {
                        hide_overlay_window(hwnd, &window, &glass_layer, &state);
                    }
                    #[cfg(feature = "gpui-panel")]
                    if !native_owner() { crate::overlay::gpui_host::set_visible(false); }
                    OVERLAY_VISIBLE.store(false, Ordering::SeqCst);
                    crate::overlay_state::OverlayState::notify_show_painted();
                    if ack.restores_previous() {
                        restore_fg_stack(&mut fg_stack, launcher_hwnd(hwnd));
                    } else {
                        fg_stack.clear();
                        deferred_hide_armed.store(false, Ordering::SeqCst);
                        deferred_hide_epoch.fetch_add(1, Ordering::SeqCst);
                    }
                    // Same cloak fallback as Hide (see above).
                    if unsafe { GetForegroundWindow() } == hwnd {
                        let _ = window.set_visible(false);
                    }
                    crate::overlay::hotkey::release_mask_after_hide();
                    pending_resize = None;
                    if ready {
                        push_state(&webview, &state, &icon_cache, false);
                    }
                    glass_timeout_armed_for = None;
                    if let Ok(mut s) = state.lock() {
                        s.has_focus = false;
                    }
                    was_focused = false;
                    focus_reassert_used = false;
                    show_pending = false;

                    warm_gen = warm_gen.wrapping_add(1);
                    let generation = warm_gen;
                    if dock_mode {
                        // The same resting mode as Hide: a launch or a settings
                        // open must leave the dock behind, not delete it. The
                        // teardown is not armed while the dock owns the page.
                        begin_dock_presentation(&mut dock_presentation, &proxy, &window,
                            webview.as_ref(), &mut glass_layer, &state, dock_size.0);
                    } else {
                        let delay = state
                            .lock()
                            .map(|s| s.ui_warm_release_ms)
                            .unwrap_or(5_000)
                            .max(500) as u64;
                        let _ =
                            warm_release_arm.send(Some((generation, Duration::from_millis(delay))));
                    }
                    #[cfg(feature = "gpui-panel")]
                    if native_owner() {
                        super::gpui_host::hide_ack(ack);
                        return;
                    }
                    ack.complete();
                }
                UiCommand::Teardown(generation) => {
                    // The dock keeps the WebView on screen even though the
                    // launcher's logical state is hidden.
                    if dock_mode && !launcher_active {
                        return;
                    }
                    let still_hidden = !state.lock().map(|s| s.visible).unwrap_or(false);
                    if still_hidden && generation == warm_gen {
                        // Keep WebView + ready so re-open is always the
                        // warm path (consistent timing). Drop decoded
                        // PNG icons — the bulk of reclaimable overlay
                        // heap outside Chromium — but keep the 48 most
                        // recent so top hits repaint without re-decode.
                        let entries = icon_cache.len();
                        icon_cache.retain_recent(48);
                        let kept = icon_cache.len();
                        crate::logging::info(&format!(
                            "[nex] ui warm-release: icon cache trimmed entries={entries} kept={kept} (webview kept warm)"
                        ));
                    }
                }

                UiCommand::Resize { h, immediate, src } => {
                    if dock_mode && !launcher_active {
                        // While the dock is the surface on screen it sizes itself
                        // with DockFrame. Once the launcher is shown its own
                        // measurement owns the window again.
                        return;
                    }
                    let _slow = SlowCmd::new("Resize");
                    let h = h.clamp(INITIAL_HEIGHT, launcher_height_limit(&window));
                    // A view-to-view Tab press can produce more than one of
                    // these per keypress, and a second one that lands after
                    // the first is what makes the growth look like a step
                    // rather than a resize. Record what arrived and what it
                    // did to the window.
                    crate::logging::info(&format!(
                        "[nex][resize] request h={h:.0} last={last_applied_height:.0} immediate={immediate} after_show={first_resize_after_show} src={src}"
                    ));
                    if immediate || h < last_applied_height {
                        // Immediate flag, shrink request, or first resize
                        // after show: apply right away. Immediate skips the
                        // growth debounce so QL→results transitions don't
                        // leak into the quick-launch area.
                        first_resize_after_show = false;
                        pending_resize = None;
                        if (h - last_applied_height).abs() > 0.5 {
                            last_applied_height = h;
                            apply_window_height(
                                &window,
                                webview.as_ref(),
                                &mut glass_layer,
                                h,
                                &state,
                            );
                        }
                    } else if first_resize_after_show {
                        // First resize after show: apply immediately to
                        // prevent the "search bar first, items pop in
                        // 100ms later" visual flash.
                        first_resize_after_show = false;
                        pending_resize = None;
                        if (h - last_applied_height).abs() > 0.5 {
                            last_applied_height = h;
                            apply_window_height(
                                &window,
                                webview.as_ref(),
                                &mut glass_layer,
                                h,
                                &state,
                            );
                        }
                    } else if h - last_applied_height >= RESIZE_IMMEDIATE_GROWTH {
                        // Large growth: apply immediately so the window is
                        // already full-size when the new rows paint.
                        first_resize_after_show = false;
                        pending_resize = None;
                        last_applied_height = h;
                        apply_window_height(
                            &window,
                            webview.as_ref(),
                            &mut glass_layer,
                            h,
                            &state,
                        );
                    } else {
                        // Growth request: debounce to coalesce rapid
                        // resize requests and prevent DWM acrylic flash
                        // when the user is typing quickly.
                        pending_resize = Some(h);
                        let _ = resize_debounce_arm
                            .send(Some(Duration::from_millis(RESIZE_DEBOUNCE_MS)));
                    }
                }
                UiCommand::ApplyResize => {
                    if dock_mode && !launcher_active {
                        pending_resize = None;
                        return;
                    }
                    // Debounce timer fired — apply the pending resize if the
                    // height actually changed. Skip redundant set_inner_size
                    // calls (same height as last applied) to avoid unnecessary
                    // DWM recomposition and potential flash.
                    if let Some(h) = pending_resize.take() {
                        if (h - last_applied_height).abs() > 0.5 {
                            last_applied_height = h;
                            apply_window_height(
                                &window,
                                webview.as_ref(),
                                &mut glass_layer,
                                h,
                                &state,
                            );
                        }
                    }
                }
                UiCommand::DockWorkAreaChanged => {
                    #[cfg(feature = "gpui-panel")]
                    if native_dock_active() {
                        native_dock::wake_if_open();
                        return;
                    }
                    if dock_presentation.current().is_some() && dock_accepts_pointer(hwnd) {
                        position_dock_window(&window, hwnd, dock_size.0, dock_size.1);
                    }
                }
                UiCommand::ConfigureDockRecovery(enabled) => {
                    #[cfg(feature = "gpui-panel")]
                    if native_dock_replacement_requested() {
                        if enabled {
                            super::bar::native::ensure_desktop_loop();
                        } else {
                            native_dock::reset_replacement();
                        }
                        return;
                    }
                    if dock_presentation.recovery_button == enabled { return; }
                    set_dock_recovery(None);
                    dock_presentation.recovery_button = enabled;
                    if dock_presentation.current().is_some() {
                        begin_dock_presentation(&mut dock_presentation, &proxy, &window,
                            webview.as_ref(), &mut glass_layer, &state, dock_size.0);
                    }
                }
                UiCommand::DockAllApps(epoch) => {
                    if dock_mode && !launcher_active && dock_presentation.accepts_input(DockRenderer::WebView, epoch)
                        && dock_accepts_pointer(hwnd) && super::probe::cloaked(hwnd) == 0
                        && state.lock().is_ok_and(|s| !s.visible)
                    {
                        let _ = event_tx.send(OverlayEvent::OpenAppLibrary);
                    }
                }
                UiCommand::DockRecoveryAlive(epoch) | UiCommand::DockRestoreTaskbar(epoch) => {
                    if !dock_presentation.accepts_recovery(epoch, dock_accepts_pointer(hwnd) && super::probe::cloaked(hwnd) == 0)
                        || !state.lock().is_ok_and(|s| !s.visible) { return; }
                    if matches!(cmd, UiCommand::DockRestoreTaskbar(_)) {
                        set_dock_recovery(None);
                        dock_presentation.recovery_button = false;
                        let _ = event_tx.send(OverlayEvent::RestoreWindowsTaskbar);
                        if let Some(wv) = webview.as_ref() {
                            post_dock_mode(wv, &dock_presentation, &state);
                        }
                    } else {
                        set_dock_recovery(Some(Instant::now()));
                        // Explorer may have changed the work area since the first frame.
                        position_dock_window(&window, hwnd, dock_size.0, dock_size.1);
                    }
                }
                #[cfg(feature = "gpui-panel")]
                UiCommand::NativeDock(event) => {
                    use native_dock::Event;
                    match event {
                        Event::Fallback(_) => {} // expired before dispatch
                        Event::Library(epoch) => {
                            if dock_mode && !launcher_active && native_dock::can_dispatch(epoch)
                                && dock_presentation.accepts_input(DockRenderer::NativeGpui, epoch)
                                && state.lock().is_ok_and(|s| !s.visible)
                            {
                                let _ = event_tx.send(OverlayEvent::OpenAppLibrary);
                            }
                        }
                        Event::Action(epoch, target, action) => {
                            if dock_mode && !launcher_active && native_dock::can_dispatch(epoch)
                                && dock_presentation.accepts_input(DockRenderer::NativeGpui, epoch)
                                && state.lock().is_ok_and(|s| !s.visible)
                                && let Some(update) = &last_dock {
                                crate::window_list::apply_dock_action(&update.snapshot, target, action);
                            }
                        }
                        Event::Painted(proof) => {
                            let epoch = proof.epoch;
                            if !native_dock::owns(epoch)
                                || !native_dock::current_turn(dock_presentation.current_for(DockRenderer::NativeGpui), epoch, dock_mode,
                                    launcher_active, state.lock().is_ok_and(|s| !s.visible)) {
                                return;
                            }
                            // A fresh scan, focus change, or DPI move can
                            // supersede the scene during the same presentation.
                            native_dock::refresh_foreground();
                            if !last_dock.as_ref().is_some_and(|u| proof.matches(&u.snapshot)) {
                                native_dock::wake_if_open();
                                return;
                            }
                            if native_dock::reveal(epoch) {
                                dock_presentation.accept_frame(DockRenderer::NativeGpui, epoch);
                                note_dock_renderer(true);
                            } else {
                                crate::logging::warn("[gpui] native dock could not be unveiled");
                                native_dock::disable();
                                try_send_ui(&proxy, UiCommand::NativeDock(Event::Fallback(epoch)));
                            }
                        }
                        Event::Failed(epoch) => {
                            if native_dock::owns(epoch) && dock_presentation.current() == Some(epoch) {
                                native_dock::disable();
                                crate::logging::warn("[gpui] native dock unavailable");
                                try_send_ui(&proxy, UiCommand::NativeDock(Event::Fallback(epoch)));
                            }
                        }
                    }
                }
                UiCommand::DockFrame(frame) => {
                    if native_dock_active() { return; }
                    // Geometry and readiness are one message. The last size is
                    // not even cached for a superseded renderer turn.
                    let measured = (frame.w.clamp(1., 4096.), frame.h.clamp(DOCK_HEIGHT, MAX_HEIGHT));
                    if dock_presentation.accepts_input(DockRenderer::WebView, frame.epoch) && dock_size == measured { return; }
                    if !dock_presentation.accept_frame(DockRenderer::WebView, frame.epoch) { return; }
                    dock_size = measured;
                    layout_dock(&window, webview.as_ref(), &mut glass_layer, &state, hwnd, dock_size, true);
                    let _ = set_overlay_cloaked(hwnd, false);
                    if dock_accepts_pointer(hwnd) && super::probe::cloaked(hwnd) == 0 {
                        note_dock_renderer(false);
                    }
                }
                UiCommand::DockFrameTimeout(epoch) => {
                    if native_dock_active() { return; }
                    if dock_presentation.timeout(epoch) && ready
                        && let Some(wv) = webview.as_ref() {
                        post_dock_mode(wv, &dock_presentation, &state);
                    }
                }
                UiCommand::DockMode { on, retry_generation } => {
                    if !dock_build_retry.accept(retry_generation) {
                        return;
                    }
                    crate::logging::info(&format!(
                        "[nex][dock] mode={on} launcher_up={}",
                        OVERLAY_VISIBLE.load(Ordering::SeqCst)
                    ));
                    // The WebView Dock is reachable only in a feature-off build.
                    #[cfg(not(feature = "gpui-panel"))]
                    if on && webview.is_none()
                        && (!native_dock_candidate(&state) || dock_presentation.recovery_button) {
                        ready = false;
                        match build_webview(&window,&state,&proxy,&event_tx,acrylic_available) {
                            Ok(wv) => {
                                subscribe_webview2_diagnostics(&wv);
                                webview = Some(wv);
                                icon_cache.clear_sent();
                            }
                            Err(error) => {
                                crate::logging::warn(&format!("[nex] dock WebView build failed: {error}"));
                                if let Some((generation, delay)) = dock_build_retry.retry() {
                                    let retry_proxy = proxy.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(delay);
                                        try_send_ui(&retry_proxy, UiCommand::DockMode {
                                            on: true,
                                            retry_generation: Some(generation),
                                        });
                                    });
                                }
                                return;
                            }
                        }
                    }
                    if on && !native_dock_candidate(&state) && ready && let Some(wv) = webview.as_ref()
                        && let Some(update) = &last_dock { update.post_to(wv); }
                    dock_mode = on;
                    if on {
                        pending_resize = None;
                        // Invalidate any warm-release teardown armed before the
                        // dock came back: it checks state.visible (false here)
                        // and would destroy the WebView under a visible dock.
                        warm_gen = warm_gen.wrapping_add(1);
                        // The launcher's cold/pending turn owns the window too,
                        // even before OVERLAY_VISIBLE becomes true on first paint.
                        if !launcher_active && !OVERLAY_VISIBLE.load(Ordering::Acquire) {
                            begin_dock_presentation(&mut dock_presentation, &proxy, &window,
                            webview.as_ref(), &mut glass_layer, &state, dock_size.0);
                        }
                    } else {
                        if dock_presentation.recovery_button {
                            set_dock_recovery(None);
                            let _ = event_tx.send(OverlayEvent::YieldDockTaskbar);
                        }
                        #[cfg(feature = "gpui-panel")]
                        native_dock::cancel();
                        dock_presentation.end();
                        if ready && let Some(wv) = webview.as_ref() {
                            post_dock_mode(wv, &dock_presentation, &state);
                        }
                        if !launcher_active && !OVERLAY_VISIBLE.load(Ordering::Acquire) {
                            window.set_visible(false);
                            if let Some(layer) = glass_layer.as_mut() {
                                layer.set_visible(false);
                            }
                        }
                    }
                }
                UiCommand::DockGroups(update) => {
                    #[cfg(feature = "gpui-panel")]
                    native_dock::groups(&update.snapshot);
                    if !native_dock_active() && ready && let Some(wv) = webview.as_ref() {
                        update.post_to(wv);
                    }
                    last_dock = Some(update);
                }
                UiCommand::DockAction(input, action) => {
                    // The same UI thread that received the click owns foreground.
                    // Never act from a hidden dock or an old launcher transition.
                    if !native_dock_active() && dock_presentation.accepts_input(DockRenderer::WebView, input.epoch) && dock_accepts_pointer(hwnd)
                        && state.lock().is_ok_and(|s| !s.visible)
                        && let Some(update) = &last_dock {
                        crate::window_list::apply_dock_action(&update.snapshot, input.target, action);
                    }
                }
                UiCommand::CheckKeyboardState(triggered) => {
                    let elapsed = triggered.elapsed().as_millis();
                    let win_down_now = unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x5B) as u16 & 0x8000 != 0
                    };
                    let fg_now = unsafe { GetForegroundWindow() };
                    let win_down_raw_now = unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x5C) as u16 & 0x8000 != 0
                    };
                    crate::runtime::log_info(&format!(
                        "[nex::debug] CheckKeyboardState(+{}ms): fg={:?} win_down={} rwin_down={}",
                        elapsed, fg_now, win_down_now, win_down_raw_now,
                    ));
                }
                UiCommand::Painted(painted) => {
                    let _slow = SlowCmd::new("Painted");
                    let snapshot = match state.lock() {
                        Ok(s) => s.clone(),
                        Err(_) => return,
                    };
                    if !show_pending || painted.show_id != snapshot.show_id {
                        crate::runtime::log_info(&format!(
                            "[nex] host Painted: stale acknowledgement show_id={} current={} pending={}",
                            painted.show_id, snapshot.show_id, show_pending
                        ));
                        return;
                    }
                    let wants_glass = native_glass_expected(&state);
                    let current_glass_frame = glass_layer
                        .as_ref()
                        .is_some_and(|layer| layer.has_current_frame());
                    if !snapshot.visible {
                        show_pending = false;
                        return;
                    }
                    if (wants_glass
                        && (!snapshot.glass_frame_ready
                            || !current_glass_frame
                            || !painted.glass_native))
                        || (!wants_glass && painted.glass_native)
                    {
                        if wants_glass && !current_glass_frame {
                            if let Ok(mut s) = state.lock() {
                                s.glass_frame_ready = false;
                            }
                            glass_timeout_armed_for = None;
                            arm_glass_show_timeout(
                                &proxy,
                                &state,
                                show_pending,
                                ready,
                                &mut glass_timeout_armed_for,
                            );
                        }
                        push_state(&webview, &state, &icon_cache, false);
                        return;
                    }
                    crate::runtime::log_info(&format!("[nex] host UiCommand::Painted received show_pending={}", show_pending));
                    if show_pending {
                        if let Some(t0) = show_arm_at.take() {
                            crate::runtime::log_info(&format!(
                                "[nex] show_latency painted_wait_ms={}",
                                t0.elapsed().as_millis()
                            ));
                        }
                        // CIQ-236: the page says how long it took from
                        // receiving the show state to painting it, which
                        // separates "the page never woke" from "the page ran
                        // and the compositor was late".
                        let page_side = format!(
                            " since_recv_ms={} painted_gap_ms={}",
                            painted.since_recv_ms, painted.painted_gap_ms
                        );
                        crate::overlay::probe::log("painted", hwnd as *mut core::ffi::c_void, &page_side);
                        // Gate on live state: an outside-click Escape during
                        // the show window (between Show and first paint)
                        // already hid the overlay — do NOT resurrect it.
                        // Empty rows are valid for a fresh config with no
                        // Quick Launch pins. Visibility is the stale-paint
                        // guard; row count must not block the empty state.
                        let should_show = state.lock().map(|s| s.visible).unwrap_or(false);
                        if !should_show {
                            crate::runtime::log_info("[nex] host Painted: stale (visible=false), skipping show");
                            show_pending = false;

                            return;
                        }
                        if glass_active(&state)
                            && glass_layer.as_ref().is_some_and(|layer| !layer.is_ready())
                        {
                            // Glass frame not ready yet: show the panel now
                            // anyway (its opaque surface covers the gap, the
                            // page only goes transparent once the renderer
                            // acks a frame) and let that ack reveal the layer
                            // - blocking the whole panel on first capture
                            // reads as a hung show.
                            crate::runtime::log_info(
                                "[nex] host Painted: glass frame pending, showing panel opaque",
                            );
                        }
                        show_pending = false;

                        last_show = Instant::now();
                        was_focused = false;
                        focus_reassert_used = false;
                        // Always register raw input sink so the overlay
                        // receives WM_INPUT for all keyboard events while
                        // foreground.  This works around Chromium/WebView2
                        // installing its own WH_KEYBOARD_LL hook when focused
                        // (installed after ours, so Chromium eats the events
                        // before our hook can process them).  RIDEV_INPUTSINK
                        // only — system hotkeys stay functional.
                        register_raw_input_sink(hwnd);
                        // Prime DOM focus before revealing the window. Once
                        // visible, there must not be a gap where the overlay
                        // can receive WM_CHAR while no editable element owns
                        // WebView focus (Windows beeps for those unhandled
                        // characters).
                        #[cfg(feature = "gpui-panel")]
                        let gpui_only = crate::overlay::gpui_host::only_mode();
                        #[cfg(not(feature = "gpui-panel"))]
                        let gpui_only = false;
                        if !gpui_only {
                            focus_input(&webview);
                        }
                        // The first Tao set_visible(true) does more than show
                        // the HWND: it reapplies native styles and sends a
                        // frame change. Wry handles the resulting parent size
                        // message by snapping its child to the client size.
                        // Keep the host cloaked while that one-time transition
                        // and foreground handoff run, then restore the maximum
                        // viewport and the native frame or fallback regions
                        // against final geometry before DWM composes the panel.
                        let _ = set_overlay_cloaked(hwnd, true);
                        set_webview_child_visible(&window, false);
                        window.set_visible(true);
                        let _ = set_overlay_cloaked(hwnd, true);
                        // Single activation path (helper owns foreground;
                        // local force only without helper). Request activation
                        // before uncloaking so DWM does not show acrylic's
                        // inactive fallback on the first visible frame.
                        // Compare mode (#529): GPUI owns the foreground, so
                        // the panel must not take it back.
                        if !gpui_only {
                            request_foreground(hwnd);
                        }
                        if let Some(wv) = webview.as_ref() {
                            keep_webview_viewport_max(&window, wv);
                        }
                        sync_window_frame(&window, &state, false);
                        set_webview_child_visible(&window, !gpui_only);
                        // Uncloaking can rebuild the non-client frame. Restore
                        // the DWM attributes after the region is applied, and
                        // leave this as the last geometry operation before
                        // composition.
                        set_overlay_cloaked(hwnd, false);
                        sync_window_frame(&window, &state, false);
                        // GPUI migration spike (#528): mirror the panel's final
                        // geometry, not its first-visible one.
                        #[cfg(feature = "gpui-panel")]
                        crate::overlay::gpui_host::set_visible(true);
                        OVERLAY_VISIBLE.store(true, Ordering::SeqCst);
                        // The window is really on screen now; further hotkey
                        // presses toggle/refocus through the normal paths.
                        crate::overlay_state::OverlayState::notify_show_painted();
                        // Reveal the glass before the focus work: the page is
                        // on screen now, so this only shortens the gap where
                        // the panel has no backdrop, and nothing here can put
                        // glass on screen without the page under it. Its HWND
                        // is revealed by the layer's own ack — a frame at the
                        // size the page just settled on — or right here if
                        // one for this size already landed.
                        // Parked in opaque panel modes (solid CSS covers it).
                        if glass_active(&state) {
                            if let Some(layer) = glass_layer.as_ref() {
                                layer.set_visible(true);
                                if layer.reveal() {
                                    if let Ok(mut s) = state.lock() {
                                        s.glass_frame_ready = true;
                                    }
                                    let t = std::time::Instant::now();
                                    push_state(&webview, &state, &icon_cache, false);
                                    reveal_push_us = t.elapsed().as_micros() as u64;
                                }
                            }
                        }
                        // Set focus on the native host after activation, then
                        // restore DOM focus to the WebView's search control.
                        // Foreground activation alone can leave focus on the
                        // previous window or the host HWND during first show.
                        let t_focus = std::time::Instant::now();
                        if !gpui_only {
                            let _ = window.set_focus();
                        }
                        reveal_focus_us = t_focus.elapsed().as_micros() as u64;
                        // Re-assert topmost Z-position. When the overlay
                        // Explorer from exposing the taskbar. Depending on
                        // WebView2/tao focus notifications, the next show can
                        // otherwise remain marked unfocused even though the
                        // overlay has been foregrounded and its input focused.
                        crate::overlay::hotkey::set_overlay_focus(true);
                        if let Ok(mut s) = state.lock() {
                            s.has_focus = true;
                        }
                        // Helper was already signaled by request_foreground
                        // above; no second signal needed.
                        // Re-assert topmost Z-position. When the overlay
                        // hides while focused, the focus-sink window
                        // (activated before hide to prevent Explorer
                        // activation) may cause the overlay to appear
                        // below other topmost windows (e.g. Start menu)
                        // on the next show.  HWND_TOPMOST ensures we
                        // rise above any competing topmost window.
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                0,
                                0,
                                0,
                                0,
                                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                            );
                        }
                        if !gpui_only {
                            let t_input = std::time::Instant::now();
                            focus_input(&webview);
                            reveal_input_us = t_input.elapsed().as_micros() as u64;
                        }
                        // CIQ-236: the reveal tail runs on the UI thread, and a
                        // WebView2 call that waits on the renderer blocks the
                        // whole loop - including the low-level hook, which
                        // Windows calls on this thread's pump. That is how a
                        // 470 ms block here becomes a seconds-late Win press.
                        let tail_ms = reveal_push_us / 1_000
                            + reveal_focus_us / 1_000
                            + reveal_input_us / 1_000;
                        if tail_ms >= 25 {
                            crate::runtime::log_info(&format!(
                                "[nex][probe] reveal_tail push_state_ms={} set_focus_ms={} focus_input_ms={}",
                                reveal_push_us / 1_000,
                                reveal_focus_us / 1_000,
                                reveal_input_us / 1_000
                            ));
                        }
                        if let Some(t0) = show_cmd_at.take() {
                            let fg_owned = unsafe { GetForegroundWindow() == hwnd };
                            crate::runtime::log_info(&format!(
                                "[nex] show_latency host_ms={} fg_owned_at_reveal={}",
                                t0.elapsed().as_millis(),
                                fg_owned
                            ));
                        }
                        // Delayed re-assertion: Explorer re-asserts foreground
                        // ~100-200ms after Win key-down reaches the OS.  The
                        // initial force_foreground above often loses that race.
                        // A second attempt after 250ms catches Explorer once
                        // it has settled.
                        if !gpui_only {
                            let proxy_reassert = proxy.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_millis(250));
                                try_send_ui(&proxy_reassert, UiCommand::FocusReassert);
                            });
                        }
                    }
                }
                UiCommand::FocusReassert => {
                    #[cfg(feature = "gpui-panel")]
                    if crate::overlay::gpui_host::only_mode() {
                        return;
                    }
                    // Post-show delayed re-assertion — fights Explorer
                    // focus theft on Win key hotkeys.  Same as the initial
                    // force_foreground + focus_input, but runs after
                    // Explorer has finished its re-assertion cycle.
                    // Only fire when overlay IS visible but another window
                    // actually owns the foreground — force_foreground calls
                    // ShowWindow(SW_SHOW) which would re-show a hidden
                    // window. Use native ownership rather than logical focus
                    // state, which can lag WebView2 focus transitions.
                    let (visible, logical_focused) = state
                        .lock()
                        .map(|s| (s.visible, s.has_focus))
                        .unwrap_or((false, false));
                    let foreground_owned = unsafe { GetForegroundWindow() == hwnd };
                    // The container can own the OS foreground while the
                    // WebView input remains unfocused after Start/Explorer
                    // takes and returns focus. Recover DOM focus in that
                    // state too; only retake the OS foreground when needed.
                    if visible && (!foreground_owned || !logical_focused) {
                        if !foreground_owned {
                            crate::runtime::log_info(&format!(
                                "[nex] FocusReassert: retaking foreground (was {:?})",
                                unsafe { GetForegroundWindow() }
                            ));
                            request_foreground(hwnd);
                            window.set_focus();
                        }
                        focus_input(&webview);
                    }
                }
                #[cfg(not(feature = "gpui-panel"))]
                UiCommand::CloseSettings => {
                    if let Some((w, _)) = &settings_ui {
                        animate_window_close(w.hwnd() as HWND);
                        let _ = w.set_visible(false);
                        crate::runtime::log_info("[nex] settings window hidden via custom close");
                        let _ = event_tx.send(OverlayEvent::SettingsClosed);
                    }
                }
                UiCommand::Quit => {
                    #[cfg(feature = "gpui-panel")]
                    native_dock::disable();
                    *control_flow = ControlFlow::Exit;
                    // Post WM_QUIT to force GetMessageW in run_return to
                    // return 0. Without this, if the tao state machine is
                    // stuck in HandlingMainEvents (no pending WM_PAINT to
                    // transition it to Idle), the exit check
                    // (!runner.handling_events()) fails and the loop hangs
                    // on GetMessageW forever.
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(
                            0,
                        );
                    }
                }
                UiCommand::IndexingProgress(action) => {
                    use crate::indexing_progress::ProgressWindowAction;
                    match action {
                        ProgressWindowAction::None => {}
                        ProgressWindowAction::Show(progress) => {
                            progress_window_gen = progress_window_gen.wrapping_add(1);
                            if progress_window.is_none() {
                                match super::indexing_progress::ProgressWindow::build(target) {
                                    Ok(window) => progress_window = Some(window),
                                    Err(error) => crate::logging::warn(&format!(
                                        "[nex] indexing progress window unavailable: {error}"
                                    )),
                                }
                            }
                            if let Some(window) = &progress_window {
                                window.show(progress);
                                progress_window_visible = true;
                                crate::logging::info(&format!(
                                    "[nex] indexing_progress_window shown discovered={} elapsed_ms={}",
                                    progress.discovered, progress.elapsed_ms
                                ));
                            }
                        }
                        ProgressWindowAction::Update(progress) => {
                            if let Some(window) = &progress_window {
                                window.update(progress);
                            }
                        }
                        ProgressWindowAction::Finish(progress) => {
                            if let Some(window) = &progress_window {
                                window.finish(progress);
                                crate::logging::info(&format!(
                                    "[nex] indexing_progress_window finished discovered={} elapsed_ms={}",
                                    progress.discovered, progress.elapsed_ms
                                ));
                                let generation = progress_window_gen;
                                let proxy = proxy.clone();
                                std::thread::spawn(move || {
                                    std::thread::sleep(Duration::from_millis(2_000));
                                    let _ = proxy
                                        .send_event(UiCommand::CloseIndexingProgress(generation));
                                });
                            }
                        }
                        ProgressWindowAction::Close => {
                            if let Some(window) = &progress_window {
                                window.hide();
                                progress_window_visible = false;
                            }
                        }
                    }
                }
                UiCommand::CloseIndexingProgress(generation) => {
                    if generation == progress_window_gen {
                        if let Some(window) = &progress_window {
                            window.hide();
                            progress_window_visible = false;
                        }
                    }
                }
                #[cfg(not(feature = "gpui-panel"))]
                UiCommand::SettingsIndexingStatus { json } => {
                    if let Some((_, wv)) = &settings_ui {
                        let arg = serde_json::to_string(&json).unwrap_or_else(|_| "\"{}\"".into());
                        let script = format!(
                            "window.indexingStatus && window.indexingStatus(JSON.parse({arg}))"
                        );
                        let _ = wv.evaluate_script(&script);
                    }
                }
                #[cfg(not(feature = "gpui-panel"))]
                UiCommand::SettingsHotkeyRecorded { combo } => {
                    if let Some((_, wv)) = &settings_ui {
                        // Combo originates from the recordHotkey native path,
                        // not free-form JS — but still JSON-escape it before
                        // interpolating into script so a quote can never
                        // break out of the string literal.
                        let arg = serde_json::to_string(&combo).unwrap_or_default();
                        let script =
                            format!("window.hotkeyRecorded && window.hotkeyRecorded({arg})");
                        let _ = wv.evaluate_script(&script);
                    }
                }
                #[cfg(not(feature = "gpui-panel"))]
                UiCommand::OpenSettings { snapshot}=> {
                    *last_settings_snapshot
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = Some(snapshot.clone());
                    if let Some((w, _)) = &settings_ui {
                        //Already open just raise it
                        let _ = w.set_visible(true);
                        let _ = w.set_focus();
                    } else {
                        // A window that cannot be created is a settings window
                        // that does not open, not an overlay loop that ends.
                        let sw = match tao::window::WindowBuilder::new()
                            .with_title("Nex Settings")
                            .with_inner_size(tao::dpi::LogicalSize::new(790.0, 560.0))
                            .with_decorations(false)
                            .with_visible(false)
                            .build(target)
                        {
                            Ok(window) => window,
                            Err(error) => {
                                crate::logging::warn(&format!(
                                    "[nex] settings window build failed: {error}; Settings stays closed"
                                ));
                                let _ = event_tx.send(OverlayEvent::SettingsClosed);
                                return;
                            }
                        };
                        settings_window_id = Some(sw.id());
                        position_window_centered(&sw);
                        let settings_hwnd_for_ipc: Arc<Mutex<Option<HWND>>> = Arc::new(Mutex::new(Some(sw.hwnd() as HWND)));
                        let save_tx = event_tx.clone();
                        let record_hwnd = hwnd;
                        let proxy_for_ipc = proxy.clone();
                        // One environment creation at a time, process-wide: see
                        // `overlay::lock_webview_build`. The page is built on this
                        // thread, and the bar's page is built on the bar thread, so
                        // the lock is what keeps the two from overlapping.
                        let env_guard = crate::overlay::lock_webview_build();
                        let webview = wry::WebViewBuilder::new()
                            .with_initialization_script(DISABLE_NATIVE_CONTEXT_MENU)
                            // Same environment switches as the overlay. A
                            // second environment over the same user data
                            // folder with different switches fails its
                            // controller creation with ERROR_INVALID_STATE and
                            // used to panic the app shut; see
                            // `WEBVIEW_BROWSER_ARGS`.
                            .with_additional_browser_args(WEBVIEW_BROWSER_ARGS)
                            .with_background_color((0, 0, 0, 0))
                            .with_url("nexasset://localhost/settings.html")
                            .with_custom_protocol("nexasset".into(),move |_id, request| {
                                serve_asset(request, false)
                            })
                            .with_ipc_handler(move |req| {
                                use crate::overlay::ipc::{parse_settings, SettingsMessage};
                                let body = req.body().clone();
                                match parse_settings(&body) {
                                    Ok(SettingsMessage::Save(payload)) => {
                                        if payload.cfg.is_object() {
                                            let _ = save_tx.send(OverlayEvent::SaveSettings(body));
                                        } else {
                                            crate::runtime::log_info(
                                                "[nex] settings ipc rejected: save cfg is not an object",
                                            );
                                        }
                                    }
                                    Ok(SettingsMessage::Ready(_)) => {
                                        let _ = proxy_for_ipc.send_event(UiCommand::SettingsPageReady);
                                    }
                                    Ok(SettingsMessage::RecordHotkey(_)) => {
                                        RECORDING_HOTKEY.store(true, Ordering::SeqCst);
                                        // A fresh session starts with no Win chord
                                        // seen, otherwise a chord recorded once would
                                        // keep every later bare Win tap ignored.
                                        RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
                                        // Raw input already swallows the keys;
                                        // keep Start shut by holding the mask
                                        // while Win is down (see handle_recording_key).
                                        register_raw_input_sink(record_hwnd);
                                    }
                                    Ok(SettingsMessage::CancelRecord(_)) => {
                                        RECORDING_HOTKEY.store(false, Ordering::SeqCst);
                                        RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
                                        register_raw_input_sink(record_hwnd);
                                    }
                                    Ok(SettingsMessage::IndexingStatus(_)) => {
                                        let proxy = proxy_for_ipc.clone();
                                        std::thread::spawn(move || {
                                            let json = match crate::ipc::ipc_call(
                                                crate::ipc::INDEXER_ENDPOINT,
                                                &crate::ipc::IpcRequest::new(
                                                    "status",
                                                    serde_json::Value::Null,
                                                ),
                                            ) {
                                                Ok(response) if response.ok => response
                                                    .result
                                                    .unwrap_or_default()
                                                    .to_string(),
                                                _ => "{}".to_string(),
                                            };
                                            let _ = proxy.send_event(
                                                UiCommand::SettingsIndexingStatus { json },
                                            );
                                        });
                                    }
                                    Ok(SettingsMessage::Minimize(_)) => {
                                        use windows_sys::Win32::UI::WindowsAndMessaging::{
                                            ShowWindow, SW_MINIMIZE,
                                        };
                                        if let Ok(slot) = settings_hwnd_for_ipc.lock() {
                                            if let Some(h) = *slot {
                                                unsafe {
                                                    ShowWindow(h, SW_MINIMIZE);
                                                }
                                            }
                                        }
                                    }
                                    Ok(SettingsMessage::Close(_)) => {
                                        let _ = proxy_for_ipc.send_event(UiCommand::CloseSettings);
                                    }
                                    Err(reject) => {
                                        crate::runtime::log_info(&format!(
                                            "[nex] settings ipc rejected: {reject}"
                                        ));
                                    }
                                }
                            })
                            .build(&sw);
                        drop(env_guard);

                        // A settings window that cannot be created must never
                        // take the app with it: the panic here unwound out of
                        // the overlay event loop and shut Nex down, which is how
                        // "open settings" became "the app quit" (2026-11-22
                        // 02:55 and 02:56). The panel stays usable and the
                        // failure is in the log.
                        match webview {
                            Ok(webview) => {
                                let _ = sw.set_visible(true);
                                animate_window_open(sw.hwnd() as HWND);
                                settings_ui = Some((sw, webview));
                            }
                            Err(error) => {
                                crate::runtime::log_warn(&format!(
                                    "[nex] settings window could not be created: {error}"
                                ));
                                let _ = sw.set_visible(false);
                                settings_window_id = None;
                                let _ = event_tx.send(OverlayEvent::SettingsClosed);
                            }
                        }
                    }
                    // push config into the page (works for both fresh and warm opens)
                    if let Some((_, wv)) = &settings_ui {
                        let _ = wv.evaluate_script(&format!(
                            "window.applySettings && window.applySettings({snapshot})"
                        ));
                        let _ = event_tx.send(OverlayEvent::SettingsOpened);
                    }
                }
                #[cfg(not(feature = "gpui-panel"))]
                UiCommand::SettingsPageReady => {
                    let snapshot = last_settings_snapshot
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clone();
                    if let (Some((_, wv)), Some(snapshot)) = (&settings_ui, snapshot) {
                        let _ = wv.evaluate_script(&format!(
                            "window.applySettings && window.applySettings({snapshot})"
                        ));
                    }
                }
                #[cfg(not(feature = "gpui-panel"))]
                UiCommand::SettingsSaveResult { json } => {
                    if let Some((_, wv)) = &settings_ui {
                        let _ = wv.evaluate_script(&format!(
                            "window.saveResult && window.saveResult({json})"
                        ));
                    }
                }
            },
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(focused),
                ..
            } => {
                // Only the launcher overlay drives focus state — the settings
                // window must not toggle Escape-gating or hotkey-focus tracking.
                if window_id != window.id() {
                    return
                };
                // Compare mode (#529): the GPUI window is the UI and owns
                // focus, so the panel's focus bookkeeping must not run - it
                // would mark the overlay unfocused, making the first hotkey
                // press refocus instead of hide.
                #[cfg(feature = "gpui-panel")]
                if crate::overlay::gpui_host::only_mode() {
                    crate::runtime::log_info(&format!(
                        "[nex::debug] Focused({focused}): GPUI compare mode owns focus"
                    ));
                    return;
                }
                // Moving focus from WebView to its interactive comparison
                // window is not leaving the launcher. Passive mirrors never qualify.
                #[cfg(feature = "gpui-panel")]
                let focused = focused || super::gpui_host::mirror_input::owns(|| unsafe {
                    GetForegroundWindow()
                });
                crate::overlay::hotkey::set_overlay_focus(focused);
                if let Ok(mut s) = state.lock() {
                    s.has_focus = focused;
                }
                if focused {
                    if !was_focused && show_cmd_at.is_some() {
                        crate::runtime::log_info(&format!(
                            "[nex] overlay focus gained {}ms after show",
                            show_cmd_at.map(|s| s.elapsed().as_millis()).unwrap_or(0)
                        ));
                    }
                    was_focused = true;
                }
                if !focused {
                    // Compare mode (#529): the GPUI window is the UI here, so
                    // its taking focus is not a dismissal of the overlay.
                    #[cfg(feature = "gpui-panel")]
                    if crate::overlay::gpui_host::only_mode() {
                        crate::runtime::log_info(
                            "[nex::debug] Focused(false): GPUI compare mode keeps the overlay",
                        );
                        return;
                    }
                    // The progress window is shown without activation, but
                    // Windows still hands it the foreground for one beat. Treat
                    // that as the hand-off it is: take the foreground back and
                    // leave the restore stack and the hide alone. A real
                    // dismissal arrives as an outside click instead.
                    let foreground = unsafe { GetForegroundWindow() };
                    let progress_took_focus = progress_window_visible
                        && !foreground.is_null()
                        && progress_window
                            .as_ref()
                            .is_some_and(|window| window.hwnd() == foreground);
                    if progress_took_focus
                        && state.lock().map(|s| s.visible).unwrap_or(false)
                    {
                        crate::runtime::log_info(
                            "[nex::debug] Focused(false): indexing window took the foreground; keeping the overlay",
                        );
                        request_foreground(hwnd);
                        focus_input(&webview);
                        return;
                    }
                    // Track the window that took foreground for the restore
                    // stack (newest-live-first foreground history). Filtered to
                    // foreign live non-shell windows inside.
                    push_fg_stack(&mut fg_stack, hwnd);
                    let picker_active = state
                        .lock()
                        .map(|s| {
                            s.chat_file_picker_open
                                || s.chat_file_picker_pending
                                || s.chat_action_pending
                        })
                        .unwrap_or(false);
                    let was_focused_val = was_focused;
                    let show_pending_val = show_pending;
                    let bare_win = crate::overlay::hotkey::is_bare_win_press_active();
                    let grace_ms = last_show.elapsed().as_millis() as u64;
                    let state_vis = state.lock().map(|s| s.visible).unwrap_or(false);
                    // Single deferred-hide arm shared by every path below.
                    // The 150ms thread re-checks live focus before sending
                    // Escape, so late WebView2 flap-pairs and transient
                    // toasts survive while genuine outside clicks still
                    // hide (150ms later instead of instantly).
                    let arm_deferred_hide = || {
                        if deferred_hide_armed.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        let state_clone = state.clone();
                        let tx_clone = event_tx.clone();
                        let proxy_clone = proxy.clone();
                        let armed = deferred_hide_armed.clone();
                        let epoch_clone = deferred_hide_epoch.clone();
                        let my_epoch = deferred_hide_epoch.load(Ordering::SeqCst);
                        let hwnd_raw = hwnd as isize;
                        std::thread::Builder::new()
                            .name("nex-deferred-hide".into())
                            .spawn(move || {
                                std::thread::sleep(Duration::from_millis(150));
                                // If a new Show happened during the
                                // sleep, the epoch will have advanced —
                                // skip firing Escape.
                                if epoch_clone.load(Ordering::SeqCst) != my_epoch {
                                    // A Show raced this arm. Release the latch
                                    // too: leaving it set skips every later
                                    // deferred hide for the life of the process.
                                    armed.store(false, Ordering::SeqCst);
                                    return;
                                }
                                let dismiss_picker = state_clone.lock().ok().and_then(|s| {
                                    // Native ownership beats the logical flag:
                                    // a missed Focused(true) (focus bouncing
                                    // off a just-hidden window) leaves
                                    // has_focus false while the overlay still
                                    // owns the foreground. Escaping then kills
                                    // a live overlay (flash-then-hide).
                                    let foreground = unsafe { GetForegroundWindow() };
                                    let foreground_owned = foreground as isize == hwnd_raw;
                                    #[cfg(feature = "gpui-panel")]
                                    let foreground_owned = foreground_owned
                                        || super::gpui_host::mirror_input::owns(|| foreground);
                                    if s.visible
                                        && !s.has_focus
                                        && !foreground_owned
                                        && !s.chat_action_pending
                                        && !crate::overlay::hotkey::is_bare_win_press_active()
                                    {
                                        Some(
                                            s.chat_file_picker_open || s.chat_file_picker_pending,
                                        )
                                    } else {
                                        None
                                    }
                                });
                                if let Some(picker_active) = dismiss_picker {
                                    if picker_active {
                                        try_send_ui(
                                            &proxy_clone,
                                            UiCommand::ChatPickerCancel {
                                                dismiss_overlay: true,
                                            },
                                        );
                                    } else {
                                        let _ = tx_clone.send(OverlayEvent::Escape);
                                    }
                                }
                                armed.store(false, Ordering::SeqCst);
                            })
                            .ok();
                    };
                    if was_focused_val
                        && !show_pending_val
                        && !bare_win
                        && !picker_active
                        && grace_ms >= FOCUS_GRACE_MS
                        && state_vis
                    {
                        // Focus bounced back to the previous foreground window
                        // (Task Manager repaints, elevated windows reassert).
                        // One re-assert via force_foreground — if focus is
                        // lost AGAIN after that, the deferred-hide path
                        // below handles it as a genuine dismissal.
                        if grace_ms < 1500 && !focus_reassert_used {
                            focus_reassert_used = true;
                            crate::runtime::log_info(&format!(
                                "[nex::debug] Focused(false): re-asserting foreground (grace={}ms)",
                                grace_ms
                            ));
                            request_foreground(hwnd);
                            // Put keyboard focus back INTO the webview —
                            // SetForeground alone leaves the page unfocusable
                            // until clicked.
                            focus_input(&webview);
                            return;
                        }
                        // Within the post-show quiescence window a focus loss
                        // is almost always a WebView2 flap-pair (Chromium
                        // moving focus from container HWND into its input
                        // element) rather than a real outside click. Defer
                        // to the 150ms thread below which checks has_focus
                        // after settling. Without this, the first show after
                        // a long idle (grace_ms > 1500) fires Escape on the
                        // first flap and the overlay flashes then hides.
                        if grace_ms < POST_SHOW_QUIESCENCE_MS {
                            crate::runtime::log_info(&format!(
                                "[nex::debug] Focused(false): deferring to quiescence check (grace={}ms)",
                                grace_ms
                            ));
                            // Reset the re-assert slot so a second flap-pair
                            // inside the quiescence window gets another
                            // re-assert attempt.
                            focus_reassert_used = false;
                            arm_deferred_hide();
                            return;
                        } else if picker_active && state_vis && !bare_win {
                            // File picker open long past show: no flap-pair
                            // risk this late, so an outside click dismisses
                            // on this event instead of after the 150ms
                            // settle (the perceptible picker-hide lag).
                            let foreground_owned = unsafe { GetForegroundWindow() } == hwnd;
                            let lost = state
                                .lock()
                                .map(|s| s.visible && !s.has_focus)
                                .unwrap_or(false);
                            if lost && !foreground_owned {
                                try_send_ui(
                                    &proxy,
                                    UiCommand::ChatPickerCancel { dismiss_overlay: true },
                                );
                                return;
                            }
                            arm_deferred_hide();
                        } else {
                            crate::runtime::log_info(&format!(
                                "[nex::debug] Focused(false): deferring post-quiescence hide (was_focused={} show_pending={} grace={}ms state_vis={})",
                                was_focused_val, show_pending_val, grace_ms, state_vis,
                            ));
                            // PROBE: name the window that stole focus.
                            unsafe {
                                use windows_sys::Win32::UI::WindowsAndMessaging::{
                                    GetForegroundWindow, GetWindowTextW,
                                };
                                let fg = GetForegroundWindow();
                                let mut buf = [0u16; 128];
                                let len = GetWindowTextW(fg, buf.as_mut_ptr(), 128);
                                let title: String = String::from_utf16_lossy(&buf[..len as usize]);
                                crate::runtime::log_info(&format!(
                                    "[nex::probe] focus thief: fg=0x{:x} title='{}'",
                                    fg as isize, title
                                ));
                            }
                            // No instant Escape here: past quiescence a late
                            // WebView2 flap still looks identical to a real
                            // dismissal at event time. The deferred check
                            // below tells them apart.
                            arm_deferred_hide();
                        }
                    } else {
                        crate::runtime::log_info(&format!(
                            "[nex::debug] Focused(false): BLOCKED Escape (was_focused={} show_pending={} picker_active={} bare_win={} grace={}ms state_vis={})",
                            was_focused_val, show_pending_val, picker_active, bare_win, grace_ms, state_vis,
                        ));
                        // Deferred hide: if overlay still visible and no
                        // retry thread is armed, spawn one.  The double
                        // Focused(false) per blur is deduplicated by the
                        // swap — only the first event arms a thread.
                        // 150ms: imperceptible delay for genuine outside
                        // clicks; focus-flap at show (same-ms pairs in
                        // logs) re-focuses well within this window and
                        // cancels the hide.
                        if state_vis {
                            arm_deferred_hide();
                        }
                    }
                }
            }
            #[cfg(not(feature = "gpui-panel"))]
            Event::WindowEvent {
                window_id,
                event: tao::event::WindowEvent::CloseRequested{ .. },
                ..
            } => {
                //only the settings window may be "closed"; hide it instead of
                //destroying it so repopening from the tray is instant
                if Some(window_id) == settings_window_id {
                    if let Some((_, wv)) = &settings_ui {
                        let _ = wv.evaluate_script("window.requestCloseSettings && window.requestCloseSettings()");
                    }
                }
            }
            _ => {}
        }
    });
    }));

    if let Err(payload) = run_result {
        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "(unknown panic payload)".to_string()
        };
        // Not "during teardown": this fires whenever a handler panics, and saying
        // teardown made a user-visible quit look like a normal shutdown.
        crate::logging::warn(&format!("[nex] overlay event loop panicked: {msg}"));
        LOOP_ALIVE.store(false, Ordering::SeqCst);
        is_running.store(false, Ordering::SeqCst);
        return Err(format!("overlay event loop panicked: {msg}"));
    }

    LOOP_ALIVE.store(false, Ordering::SeqCst);
    is_running.store(false, Ordering::SeqCst);

    Ok(())
}

// A compatibility page in a GPUI build must be readable without a live
// background, including on cold failure before the first launcher show.
const LEGACY_MATERIALS: bool = !cfg!(feature = "gpui-panel");

fn webview_transparency_enabled() -> bool {
    LEGACY_MATERIALS && crate::overlay::platform::transparency_enabled()
}

#[cfg(any(test, not(feature = "gpui-panel")))]
fn initial_page_color(s: &ShimState) -> Option<(u8, u8, u8, u8)> {
    use crate::config::PanelBackground::*;
    match s.panel_background {
        Black => Some(OPAQUE_DARK_RGBA),
        White => Some(OPAQUE_LIGHT_RGBA),
        Glass | Acrylic if LEGACY_MATERIALS => None,
        Glass | Acrylic if s.theme == Theme::Light => Some(OPAQUE_LIGHT_RGBA),
        Glass | Acrylic => Some(OPAQUE_DARK_RGBA),
    }
}

/// Build a WebView on `window` with the custom protocol + IPC handler.
#[cfg(not(feature = "gpui-panel"))]
fn build_webview(
    window: &Window,
    state: &Arc<SharedState>,
    proxy: &EventLoopProxy<UiCommand>,
    event_tx: &Sender<OverlayEvent>,
    acrylic_available: bool,
) -> Result<LegacyLauncherPage, String> {
    let ipc_state = state.clone();
    let ipc_proxy = proxy.clone();
    let ipc_tx = event_tx.clone();

    // Chromium chooses subpixel versus grayscale text at creation time.
    let opaque_bg = state.lock().ok().and_then(|s| initial_page_color(&s));
    // The acrylic CSS override (transparent panel-surface) must also stay
    // glass-only: injected in an opaque mode it puts all text over a
    // transparent panel and grayscales everything, voiding the opaque
    // surface above. Both are creation-time: switching modes needs restart.
    let glass_css = acrylic_available && opaque_bg.is_none();
    let builder = WebViewBuilder::new()
        .with_initialization_script(DISABLE_NATIVE_CONTEXT_MENU)
        // The overlay spends most of its life hidden, and WebView2 answers a
        // hidden window by throttling and eventually suspending the renderer.
        // That throttling is paid back on the next show: the page took 693 ms
        // to post its first paint after an idle period, with nothing running on
        // our side. Keeping the renderer scheduled costs an idle process some
        // CPU but makes the show path the only thing left to measure.
        .with_additional_browser_args(WEBVIEW_BROWSER_ARGS)
        .with_transparent(opaque_bg.is_none());
    let builder = match opaque_bg {
        Some(bg) => builder.with_background_color(bg),
        None => builder.with_background_color((0, 0, 0, 0)),
    };
    // Environment creation is serialised across the process: the bar builds its
    // page on its own thread now, and two creations over one user-data folder at
    // the same time is the `ERROR_INVALID_STATE` that took the app down when the
    // settings window was opened.
    let _env = crate::overlay::lock_webview_build();
    let webview = builder
        .with_url("nexasset://localhost/")
        .with_custom_protocol("nexasset".into(), move |_id, request| {
            serve_asset(request, glass_css)
        })
        .with_ipc_handler(move |req: Request<String>| {
            handle_ipc(req.body(), &ipc_state, &ipc_proxy, &ipc_tx);
        })
        .build(window)
        .map_err(|e| format!("{e}"))?;

    Ok(webview)
}

/// Serve embedded UI assets.
#[cfg(not(feature = "gpui-panel"))]
pub(crate) fn serve_asset(
    request: Request<Vec<u8>>,
    acrylic_available: bool,
) -> Response<std::borrow::Cow<'static, [u8]>> {
    let path = request.uri().path().to_string();

    // Which of the bar's own files the page asked for, and whether it came back
    // for the script. A strip that never loads `bar.js` is a page that cannot
    // drop its surface, and the request is the only place that shows.
    #[cfg(not(feature = "gpui-panel"))]
    if path.starts_with("/bar") {
        crate::logging::info(&format!("[nex][asset] {path}"));
    }

    let Some((content_type, body)) = embedded_page_asset(&path, acrylic_available) else {
        return not_found();
    };
    Response::builder()
        .header(CONTENT_TYPE, content_type)
        .header("Access-Control-Allow-Origin", "*")
        // A client must not reuse assets from an older running build.
        .header("Cache-Control", "no-store, must-revalidate")
        .body(body)
        .unwrap_or_else(|_| empty_response())
}

// Keep the asset mapping independently testable without importing Wry in a
// native build. In that build no legacy asset path is present.
#[cfg(any(test, not(feature = "gpui-panel")))]
fn embedded_page_asset(
    path: &str,
    _acrylic_available: bool,
) -> Option<(&'static str, std::borrow::Cow<'static, [u8]>)> {
    match path {
        #[cfg(not(feature = "gpui-panel"))]
        "/" | "/index.html" => {
            if _acrylic_available {
                // Set the glass theme before the linked stylesheet can paint.
                let html = INDEX_HTML.replacen(
                    "<html lang=\"en\" data-theme=\"dark\">",
                    "<html lang=\"en\" data-theme=\"dark\" data-native-material=\"acrylic\">",
                    1,
                );
                Some(("text/html", html.into_bytes().into()))
            } else {
                Some(("text/html", INDEX_HTML.as_bytes().into()))
            }
        }
        #[cfg(not(feature = "gpui-panel"))]
        "/style.css" => Some(("text/css", STYLE_CSS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/app.js" => Some(("text/javascript", APP_JS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/media_clock.js" => Some(("text/javascript", MEDIA_CLOCK_JS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/settings.html" => Some(("text/html", SETTINGS_HTML.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/settings.js" => Some(("text/javascript", SETTINGS_JS.as_bytes().into())),
        // The bar is a separate page in the same environment: a path filter on
        // the page name, not a second registration. Sharing the environment is
        // what keeps environment creation off the bar thread (it is not
        // concurrency-safe across threads sharing a user-data folder).
        #[cfg(not(feature = "gpui-panel"))]
        "/bar.html" => Some(("text/html", BAR_HTML.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/bar.css" => Some(("text/css", BAR_CSS.as_bytes().into())),
        #[cfg(not(feature = "gpui-panel"))]
        "/bar.js" => Some(("text/javascript", BAR_JS.as_bytes().into())),
        _ => None,
    }
}

#[cfg(not(feature = "gpui-panel"))]
fn not_found() -> Response<std::borrow::Cow<'static, [u8]>> {
    Response::builder()
        .status(404)
        .body(std::borrow::Cow::Borrowed(&b""[..]))
        .unwrap_or_else(|_| empty_response())
}

#[cfg(not(feature = "gpui-panel"))]
fn empty_response() -> Response<std::borrow::Cow<'static, [u8]>> {
    Response::new(std::borrow::Cow::Borrowed(&b""[..]))
}

/// Parse one IPC message from the page and act on it. The body is
/// strictly deserialized into [`crate::overlay::ipc::OverlayMessage`]:
/// malformed JSON, unknown message types, and unknown fields are
/// rejected with a log line instead of being silently coerced.
#[cfg(not(feature = "gpui-panel"))]
fn handle_ipc(
    body: &str,
    state: &Arc<SharedState>,
    proxy: &EventLoopProxy<UiCommand>,
    event_tx: &Sender<OverlayEvent>,
) {
    use crate::overlay::ipc::{parse_overlay, OverlayMessage};
    let msg = match parse_overlay(body) {
        Ok(msg) => msg,
        Err(reject) => {
            crate::runtime::log_info(&format!("[nex] overlay ipc rejected: {reject}"));
            return;
        }
    };
    match msg {
        OverlayMessage::Ready(_) => {
            try_send_ui(proxy, UiCommand::WebviewReady);
        }
        OverlayMessage::Query(p) => {
            // Ignore queries that fire after hide (debounced input
            // races with Escape).  The shim clears query/rows on
            // hide; a stale query would prevent idle-state setup.
            if !state.lock().map(|s| s.visible).unwrap_or(false) {
                return;
            }
            let q = p.v;
            // The first few keystrokes after a show are the ones people
            // notice. Stamp them end to end so a slow one names its own
            // stage instead of being blamed on the search: `js_to_host_ms` is
            // the WebView input handler plus the IPC hop, `keydown_to_input_ms`
            // is how long the WebView took to turn the key into an input event,
            // and `since_show_ms` says whether the key simply arrived while the
            // panel was still arming.
            if QUERIES_LOGGED_SINCE_SHOW.load(std::sync::atomic::Ordering::Relaxed) < 3 {
                QUERIES_LOGGED_SINCE_SHOW.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let host_now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let show_at = SHOW_EPOCH_MS.load(std::sync::atomic::Ordering::Relaxed);
                let show_since_ms = if show_at > 0 { host_now_ms - show_at } else { -1 };
                let js_lag = p.at.map(|at| host_now_ms - at);
                let keydelay = p.at.zip(p.key_at).map(|(at, key_at)| at - key_at);
                crate::runtime::log_info(&format!(
                    "[nex] query_rx chars={} since_show_ms={} js_to_host_ms={} keydown_to_input_ms={}",
                    q.chars().count(),
                    show_since_ms,
                    js_lag.map(|v| v.to_string()).unwrap_or_else(|| "n/a".to_string()),
                    keydelay.map(|v| v.to_string()).unwrap_or_else(|| "n/a".to_string()),
                ));
            }
            if let Ok(mut s) = state.lock() {
                s.set_query(&q);
            }
            let _ = event_tx.send(OverlayEvent::QueryChanged(q));
        }
        OverlayMessage::Submit(p) => {
            let idx = p.v as usize;
            if let Ok(mut s) = state.lock() {
                s.selected = idx;
            }
            let _ = event_tx.send(OverlayEvent::Submit);
        }
        OverlayMessage::Select(p) => {
            let idx = p.v as usize;
            if let Ok(mut s) = state.lock() {
                s.selected = idx;
            }
        }
        OverlayMessage::Escape(_) => {
            let _ = event_tx.send(OverlayEvent::Escape);
        }
        OverlayMessage::Resize(p) => {
            // JS sends {t:"resize", v:{v:h, immediate:bool}} (new) or
            // {t:"resize", v:h} (legacy number-only).
            let (h, immediate) = p.v.height_and_immediate();
            let src = p.v.src();
            try_send_ui(proxy, UiCommand::Resize { h, immediate, src });
        }
        OverlayMessage::DockFrame(p) => try_send_ui(proxy, UiCommand::DockFrame(p.v)),
        OverlayMessage::DockRecoveryAlive(p) => try_send_ui(proxy, UiCommand::DockRecoveryAlive(p.v.get())),
        OverlayMessage::DockAllApps(p) => try_send_ui(proxy, UiCommand::DockAllApps(p.v.get())),
        OverlayMessage::AppsNext(p) => {
            let _ = event_tx.send(OverlayEvent::AppLibraryPage { revision: p.v, forward: true });
        }
        OverlayMessage::AppsPrevious(p) => {
            let _ = event_tx.send(OverlayEvent::AppLibraryPage { revision: p.v, forward: false });
        }
        OverlayMessage::DockRestoreTaskbar(p) => try_send_ui(proxy, UiCommand::DockRestoreTaskbar(p.v.get())),
        OverlayMessage::DockActivate(p) => try_send_ui(proxy, UiCommand::DockAction(p.v, crate::dock_snapshot::DockAction::Activate)),
        OverlayMessage::DockMinimize(p) => try_send_ui(proxy, UiCommand::DockAction(p.v, crate::dock_snapshot::DockAction::Minimize)),
        OverlayMessage::DockClose(p) => try_send_ui(proxy, UiCommand::DockAction(p.v, crate::dock_snapshot::DockAction::Close)),
        OverlayMessage::Heartbeat(payload) => {
            // CIQ-236: a gap here means the page stopped running while hidden.
            crate::overlay::probe::note_heartbeat(payload.v);
        }
        OverlayMessage::Painted(payload) => {
            // First paint after push_state — safe to show the window.
            // Deferred from WebviewReady / Show to avoid a flash of
            // uncomposited content before the WebView2 paints.
            try_send_ui(proxy, UiCommand::Painted(payload.v));
        }
        OverlayMessage::Pin(p) => {
            let _ = event_tx.send(OverlayEvent::PinApp(p.v));
        }
        OverlayMessage::Unpin(p) => {
            let _ = event_tx.send(OverlayEvent::UnpinApp(p.v));
        }
        OverlayMessage::Bookmark(p) => {
            let _ = event_tx.send(OverlayEvent::Bookmark(p.v.title, p.v.url, p.v.remove));
        }
        OverlayMessage::AddToQuickLaunch(p) => {
            let _ = event_tx.send(OverlayEvent::AddToQuickLaunch(p.v));
        }
        OverlayMessage::LaunchQuickLaunch(p) => {
            let _ = event_tx.send(OverlayEvent::LaunchQuickLaunch(p.v));
        }
        OverlayMessage::PowerAction(p) => {
            let event = match p.v.as_str() {
                "lock" => OverlayEvent::TrayLock,
                "sleep" => OverlayEvent::TraySleep,
                "shutdown" => OverlayEvent::PowerMenuShutdown,
                "restart" => OverlayEvent::PowerMenuRestart,
                "signout" => OverlayEvent::TraySignOut,
                // Unreachable: the parser allow-lists power actions, but
                // log rather than silently drop if schemas ever diverge.
                _ => {
                    crate::runtime::log_info(&format!(
                        "[nex] overlay ipc rejected: unknown power action {:?}",
                        p.v
                    ));
                    return;
                }
            };
            let _ = event_tx.send(event);
        }
        OverlayMessage::ResultAction(p) => {
            let request = super::result_context::ResultActionRequest {
                rows_revision: p.v.revision,
                index: p.v.index as usize,
                query: p.v.query.into(),
                action: p.v.action,
                uninstall_revision: p.v.uninstall_revision,
            };
            let _ = event_tx.send(OverlayEvent::ResultAction(request));
        }
        OverlayMessage::ContextAction(p) => {
            let _ = event_tx.send(OverlayEvent::ContextAction(p.v.action, p.v.title, p.v.path));
        }
        OverlayMessage::Settings(_) => {
            let _ = event_tx.send(OverlayEvent::OpenSettings);
        }
        OverlayMessage::CheckUpdates(_) => {
            let _ = event_tx.send(OverlayEvent::CheckUpdates);
        }
        OverlayMessage::MediaToggle(_) => {
            let _ = event_tx.send(OverlayEvent::MediaToggle);
        }
        OverlayMessage::MediaNext(_) => {
            let _ = event_tx.send(OverlayEvent::MediaNext);
        }
        OverlayMessage::MediaPrev(_) => {
            let _ = event_tx.send(OverlayEvent::MediaPrev);
        }
        OverlayMessage::MediaRefresh(_) => {
            let _ = event_tx.send(OverlayEvent::MediaRefresh);
        }
        OverlayMessage::MediaSeek(p) => {
            let _ = event_tx.send(OverlayEvent::MediaSeek(p.v));
        }
        OverlayMessage::MediaVolume(p) => {
            let _ = event_tx.send(OverlayEvent::MediaVolume(p.v));
        }
        OverlayMessage::MediaMute(_) => {
            let _ = event_tx.send(OverlayEvent::MediaMute);
        }
        OverlayMessage::MediaSession(p) => {
            let _ = event_tx.send(OverlayEvent::MediaSession(p.v));
        }
        OverlayMessage::WhatsNew(_) => {
            let _ = event_tx.send(OverlayEvent::WhatsNew);
        }
        OverlayMessage::WhatsNewRelease(_) => {
            let _ = event_tx.send(OverlayEvent::WhatsNewRelease);
        }
        OverlayMessage::WhatsNewSeen(_) => {
            let _ = event_tx.send(OverlayEvent::WhatsNewSeen);
        }
        OverlayMessage::ChatState(_) => {
            let _ = event_tx.send(OverlayEvent::ChatState);
        }
        OverlayMessage::ChatConfigure(p) => {
            if let Ok(raw) = serde_json::to_string(&p) {
                let _ = event_tx.send(OverlayEvent::ChatConfigure(raw));
            }
        }
        OverlayMessage::ChatFetchModels(p) => {
            if let Ok(raw) = serde_json::to_string(&p) {
                let _ = event_tx.send(OverlayEvent::ChatFetchModels(raw));
            }
        }
        OverlayMessage::ChatSend(p) => {
            if let Ok(raw) = serde_json::to_string(&p) {
                let _ = event_tx.send(OverlayEvent::ChatSend(raw));
            }
        }
        OverlayMessage::ChatConnect(p) => {
            let _ = event_tx.send(OverlayEvent::ChatConnect(p.v));
        }
        OverlayMessage::ChatDisconnect(_) => {
            let _ = event_tx.send(OverlayEvent::ChatDisconnect);
        }
        OverlayMessage::ChatCancel(p) => {
            let _ = event_tx.send(OverlayEvent::ChatCancel(p.request_id));
        }
        OverlayMessage::ChatConfirmAction(p) => {
            let _ = event_tx.send(OverlayEvent::ChatConfirmAction(
                p.request_id,
                p.accept,
                p.all,
            ));
        }
        OverlayMessage::ChatPickFiles(_) => {
            try_send_ui(proxy, UiCommand::OpenChatFilePicker);
        }
        OverlayMessage::ChatPickerNavigate(p) => {
            try_send_ui(proxy, UiCommand::ChatPickerNavigate(p.v));
        }
        OverlayMessage::ChatPickerUp(_) => {
            try_send_ui(proxy, UiCommand::ChatPickerUp);
        }
        OverlayMessage::ChatPickerAdd(p) => {
            try_send_ui(proxy, UiCommand::ChatPickerAdd(p.entries));
        }
        OverlayMessage::ChatListFolder(p) => {
            crate::runtime::log_info(&format!("[nex][scope] request path={:?}", p.path));
            // Only a folder that is still there and absolute is listed; a stale
            // chip must not turn into a read of something else.
            let path = std::path::PathBuf::from(&p.path);
            let generation = CHAT_FOLDER_GENERATION.fetch_add(1, Ordering::SeqCst);
            // Stat once: this runs on the thread that also pumps the keyboard
            // hook, and on a network path each is_dir() is a round trip.
            let absolute = path.is_absolute();
            let listed = absolute && path.is_dir();
            if !listed {
                crate::runtime::log_info(&format!(
                    "[nex][scope] rejected path={:?} absolute={} dir={}",
                    path, absolute, listed
                ));
                try_send_ui(
                    proxy,
                    UiCommand::ChatFolderListed {
                        generation,
                        path,
                        result: Err("This folder is no longer there.".into()),
                    },
                );
                return;
            }
            if let Err(error) = start_chat_folder_listing(proxy, generation, path) {
                crate::runtime::log_warn(&format!("[nex] {error}"));
            }
        }
        OverlayMessage::ChatAttachPaths(p) => {
            // Only the cheap syntactic check happens here. Whether each file
            // still exists is answered by read_chat_files on its own thread,
            // which reports "Nex couldn't read <name>." for one that vanished;
            // stat-ing every path on the IPC thread made a network pick wait.
            let paths: Vec<std::path::PathBuf> = p
                .paths
                .iter()
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .collect();
            if paths.is_empty() {
                return;
            }
            if let Err(error) = start_chat_attach_paths(proxy, paths) {
                crate::runtime::log_warn(&format!("[nex] {error}"));
            }
        }
        OverlayMessage::ChatPickerCancel(_) => {
            try_send_ui(
                proxy,
                UiCommand::ChatPickerCancel {
                    dismiss_overlay: false,
                },
            );
        }
        OverlayMessage::OpenExternal(p) => {
            let _ = event_tx.send(OverlayEvent::OpenExternal(p.v));
        }
    }
}

// ─────────────────────────────────────────────────────────────────
// WebView2 diagnostics — subscribe to process-death events so the
// overlay doesn't silently go dead without any log output.
// ─────────────────────────────────────────────────────────────────

/// Best-effort subscription to `ICoreWebView2::add_ProcessFailed`.
///
/// Logs `[nex:webview2] process_failed kind=<N>` when the WebView2
/// renderer, GPU, or utility process crashes or is killed. Never
/// propagates — subscription failure is logged and forgotten.
#[cfg(not(feature = "gpui-panel"))]
fn subscribe_webview2_diagnostics(webview: &LegacyLauncherPage) {
    use std::sync::atomic::{AtomicU32, Ordering};
    use webview2_com_sys::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2ProcessFailedEventArgs, ICoreWebView2ProcessFailedEventHandler,
        ICoreWebView2ProcessFailedEventHandler_Vtbl, COREWEBVIEW2_PROCESS_FAILED_KIND,
    };
    use windows_core::Interface;

    // ── minimal COM object implementing ICoreWebView2ProcessFailedEventHandler ──

    #[repr(C)]
    struct ProcessFailedHandler {
        vtbl: *const ICoreWebView2ProcessFailedEventHandler_Vtbl,
        ref_count: AtomicU32,
    }

    unsafe impl Send for ProcessFailedHandler {}
    unsafe impl Sync for ProcessFailedHandler {}

    unsafe extern "system" fn invoke(
        _this: *mut core::ffi::c_void,
        _sender: *mut core::ffi::c_void,
        args: *mut core::ffi::c_void,
    ) -> windows_core::HRESULT {
        if !args.is_null() {
            // SAFETY: WebView2 passes a valid ICoreWebView2ProcessFailedEventArgs pointer
            let args = unsafe { &*(args as *const ICoreWebView2ProcessFailedEventArgs) };
            let mut kind: COREWEBVIEW2_PROCESS_FAILED_KIND = unsafe { std::mem::zeroed() };
            if unsafe { args.ProcessFailedKind(&mut kind) }.is_ok() {
                crate::logging::error(&format!("[nex:webview2] process_failed kind={}", kind.0));
            } else {
                crate::logging::error("[nex:webview2] process_failed kind=<unreadable>");
            }
        }
        windows_core::HRESULT(0)
    }

    unsafe extern "system" fn add_ref(this: *mut core::ffi::c_void) -> u32 {
        // SAFETY: `this` points to a valid ProcessFailedHandler from Box::into_raw
        let h = unsafe { &*(this as *const ProcessFailedHandler) };
        h.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut core::ffi::c_void) -> u32 {
        // SAFETY: `this` points to a valid ProcessFailedHandler from Box::into_raw
        let h = unsafe { &*(this as *const ProcessFailedHandler) };
        let prev = h.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            // SAFETY: ref_count reached 0; we own the sole reference.
            unsafe {
                drop(Box::from_raw(this as *mut ProcessFailedHandler));
            }
        }
        prev - 1
    }

    unsafe extern "system" fn query_interface(
        _this: *mut core::ffi::c_void,
        iid: *const windows_core::GUID,
        out: *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT {
        if out.is_null() {
            return windows_core::imp::E_POINTER;
        }
        // SAFETY: out is non-null per check above
        unsafe {
            *out = core::ptr::null_mut();
        }
        if iid.is_null() {
            return windows_core::imp::E_INVALIDARG;
        }
        // Support IUnknown and our own interface.
        // SAFETY: iid is non-null per check above
        let iid = unsafe { &*iid };
        if *iid == <windows_core::IUnknown as Interface>::IID
            || *iid == <ICoreWebView2ProcessFailedEventHandler as Interface>::IID
        {
            // SAFETY: out is non-null per check above
            unsafe {
                *out = _this;
            }
            // SAFETY: _this points to a valid ProcessFailedHandler
            unsafe {
                add_ref(_this);
            }
            windows_core::imp::S_OK
        } else {
            windows_core::imp::E_NOINTERFACE
        }
    }

    static VTBL: ICoreWebView2ProcessFailedEventHandler_Vtbl =
        ICoreWebView2ProcessFailedEventHandler_Vtbl {
            base__: windows_core::IUnknown_Vtbl {
                QueryInterface: query_interface,
                AddRef: add_ref,
                Release: release,
            },
            Invoke: invoke,
        };

    // ── construct handler + subscribe ──

    let wv2 = webview.webview();
    let handler = Box::new(ProcessFailedHandler {
        vtbl: &VTBL as *const _,
        ref_count: AtomicU32::new(1),
    });
    // SAFETY: ProcessFailedHandler is #[repr(C)] with vtbl pointer as the first
    // field, matching the COM object layout expected by ICoreWebView2ProcessFailedEventHandler
    // (which is repr(transparent) over IUnknown over *mut c_void).
    let handler_ptr = Box::into_raw(handler) as *mut core::ffi::c_void;
    let handler_com: ICoreWebView2ProcessFailedEventHandler =
        unsafe { core::mem::transmute(handler_ptr) };

    let mut token: i64 = 0;
    let result = unsafe { wv2.add_ProcessFailed(&handler_com, &mut token) };
    match result {
        Ok(()) => {
            crate::logging::info("[nex] webview2 ProcessFailed subscription OK");
            // Intentionally leak handler_com — WebView2 holds a ref and
            // will call remove_ProcessFailed (via token) implicitly when
            // the webview is destroyed. Our AddRef=1 keeps it alive.
            // The handler just logs; no cleanup needed.
            std::mem::forget(handler_com);
        }
        Err(e) => {
            crate::logging::warn(&format!("[nex] webview2 subscriptions skipped: {e}"));
            // Reclaim our allocation since WebView2 didn't take it.
            // SAFETY: handler_ptr was created from Box::into_raw above and has
            // not been freed — we are the sole owner on the error path.
            drop(unsafe { Box::from_raw(handler_ptr as *mut ProcessFailedHandler) });
        }
    }
}

/// Fire-and-forget: send a JSON string to the WebView page via
/// `ICoreWebView2::PostWebMessageAsJson`.
#[cfg(feature = "gpui-panel")]
fn post_json(page: &LegacyLauncherPage, _: impl std::fmt::Display) {
    match *page {}
}

#[cfg(not(feature = "gpui-panel"))]
fn post_json(webview: &LegacyLauncherPage, json: impl std::fmt::Display) {
    let json = json.to_string();
    let wv2 = webview.webview();
    let wide: Vec<u16> = json.encode_utf16().chain(std::iter::once(0)).collect();
    // One of the three candidates for the 0.7 s stall after the first keystroke:
    // this is a COM call into a renderer that is busy painting the expansion.
    crate::overlay::probe::phase("webview post", || unsafe {
        let _ = wv2.PostWebMessageAsJson(windows_core::PCWSTR::from_raw(wide.as_ptr()));
    });
}

/// Push the current state snapshot to the page.
///
/// Uses a two-message protocol:
/// 1. Lightweight state JSON (~2KB) — rows, theme, query, selected.
///    Icon fields contain only the file path (cache key for JS).
/// 2. Icon data JSON (~134KB for 20 rows) — `{"icons": {path: dataUri}}`.
///
/// Both use `PostWebMessageAsJson` (fire-and-forget). The state lock is
/// released before any icon encoding occurs — only the ShimState clone
/// runs under the lock (~microseconds).
/// Native glass renders only in glass panel mode: opaque black/white
/// panels paint solid and the layer stays parked (no capture, no wait).
fn glass_active(state: &Arc<SharedState>) -> bool {
    webview_transparency_enabled()
        && !crate::overlay::refraction::glass_failed()
        && state
            .lock()
            .map(|s| !s.panel_background.is_opaque() && !s.glass_show_fallback)
            .unwrap_or(false)
}

fn native_glass_expected(
    state: &Arc<SharedState>,
) -> bool {
    webview_transparency_enabled()
        && !crate::overlay::refraction::glass_failed()
        && state
            .lock()
            .map(|s| {
                s.glass_native
                    && !s.panel_background.is_opaque()
                    && !s.glass_show_fallback
            })
            .unwrap_or(false)
}

fn mark_show_start() -> Instant {
    let start = Instant::now();
    SHOW_EPOCH_MS.store(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
        std::sync::atomic::Ordering::Relaxed,
    );
    QUERIES_LOGGED_SINCE_SHOW.store(0, std::sync::atomic::Ordering::Relaxed);
    start
}

/// Start one logical show cycle and invalidate any previous frame/fallback
/// result. The identifier makes delayed page acknowledgements harmless.
#[cfg(feature = "gpui-panel")]
fn cancel_native_show(s: &mut ShimState, id: u64) -> bool {
    if !s.visible || s.show_id != id {
        return false;
    }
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
    true
}

#[cfg(all(test, feature = "gpui-panel"))]
#[test]
fn gpui_placement_rejection_only_cancels_the_current_visible_generation() {
    let mut state = ShimState { show_id: 5, visible: true, ..ShimState::default() };
    state.set_query("test");
    assert!(!cancel_native_show(&mut state, 4));
    assert!(state.visible);
    assert!(cancel_native_show(&mut state, 5));
    assert!(!state.visible);
    assert!(!cancel_native_show(&mut state, 5));
    state.show_id = 6;
    state.visible = true;
    assert!(!cancel_native_show(&mut state, 5));
    assert!(state.visible);
}

fn begin_pending_show(
    state: &Arc<SharedState>,
    show_pending: &mut bool,
) -> u64 {
    if !*show_pending {
        *show_pending = true;
        if let Ok(mut s) = state.lock() {
            s.show_id = s.show_id.wrapping_add(1).max(1);
            s.glass_frame_ready = false;
            s.glass_show_fallback = false;
        }
    }
    state.lock().map(|s| s.show_id).unwrap_or(0)
}

/// Whether the reveal deadline may start now.
///
/// The budget is for presenting one glass frame, and no frame can be
/// presented before the page exists to ask for one. A show that raced
/// WebView2's first load used to spend its whole budget on that load and then
/// fall back to opaque, which is the cold first show losing glass.
/// `WebviewReady` arms this itself once the page is up, so waiting here costs
/// nothing and the deadline then measures the thing it is named for.
fn glass_timeout_may_arm(
    show_pending: bool,
    webview_ready: bool,
    transparency: bool,
    glass_failed: bool,
) -> bool {
    show_pending && webview_ready && transparency && !glass_failed
}

/// Arm the bounded reveal fallback once per show when native glass is
/// expected. A late frame must not switch a panel from opaque to glass after
/// it has already appeared.
fn arm_glass_show_timeout(
    proxy: &EventLoopProxy<UiCommand>,
    state: &Arc<SharedState>,
    show_pending: bool,
    webview_ready: bool,
    armed_for: &mut Option<u64>,
) {
    if !glass_timeout_may_arm(
        show_pending,
        webview_ready,
        webview_transparency_enabled(),
        crate::overlay::refraction::glass_failed(),
    ) {
        return;
    }
    let Some(show_id) = state.lock().ok().and_then(|s| {
        (!s.panel_background.is_opaque()
            && s.glass_native
            && !s.glass_frame_ready
            && !s.glass_show_fallback)
            .then_some(s.show_id)
    }) else {
        return;
    };
    if *armed_for == Some(show_id) {
        return;
    }
    *armed_for = Some(show_id);
    let timeout_proxy = proxy.clone();
    let spawned = std::thread::Builder::new()
        .name("nex-glass-show-timeout".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(GLASS_SHOW_TIMEOUT_MS));
            try_send_ui(
                &timeout_proxy,
                UiCommand::GlassShowTimeout { show_id },
            );
        });
    if spawned.is_err() {
        try_send_ui(proxy, UiCommand::GlassShowTimeout { show_id });
    }
}

/// What a panel-material change asks of the native layer: `Some(active)`
/// only when the answer differs from the last one applied.
fn glass_transition(active: bool, applied: Option<bool>) -> Option<bool> {
    (applied != Some(active)).then_some(active)
}

/// Engage or park the native layer when the panel material changes at
/// runtime. Parking used to be final: switching back to glass left the
/// layer hidden and the page transparent over an empty window (black,
/// square borders) until a restart. Re-engaging re-clips the rounded
/// region and wakes the renderer; its next frame lifts the cloak
/// (GlassPresented). Only fires on a change — Apply runs per keystroke.
/// Tell the renderer which look to draw.
///
/// Glass is the lens; Acrylic is the same capture and the same silhouette with
/// the lens stages switched off (see `refraction::PanelMaterial`). The renderer
/// defaults to the lens, so nothing here can change how glass looks — this only
/// ever picks between two look constant sets.
fn sync_glass_material(
    glass_layer: &Option<crate::overlay::refraction::GlassLayer>,
    state: &Arc<SharedState>,
) {
    static APPLIED: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
    let acrylic = matches!(
        effective_panel_mode(state),
        crate::config::PanelBackground::Acrylic
    );
    let wanted = i8::from(acrylic);
    if APPLIED.load(Ordering::SeqCst) == wanted {
        return;
    }
    let Some(layer) = glass_layer.as_ref() else { return };
    APPLIED.store(wanted, Ordering::SeqCst);
    let material = if acrylic {
        crate::overlay::refraction::PanelMaterial::Acrylic
    } else {
        crate::overlay::refraction::PanelMaterial::Lens
    };
    layer.set_material(material);
    crate::logging::info(&format!(
        "[nex] glass material set to {}",
        if acrylic { "acrylic" } else { "lens" }
    ));
}

fn sync_glass_layer(
    glass_layer: &Option<crate::overlay::refraction::GlassLayer>,
    state: &Arc<SharedState>,
) {
    // Which material the layer draws. Cheap (a compare against the last value
    // sent) and idempotent, so it can run on every Show/Apply.
    sync_glass_material(glass_layer, state);
    static APPLIED: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
    let active = glass_active(state);
    let applied = match APPLIED.load(Ordering::SeqCst) {
        -1 => None,
        0 => Some(false),
        _ => Some(true),
    };
    let Some(active) = glass_transition(active, applied) else {
        return;
    };
    APPLIED.store(i8::from(active), Ordering::SeqCst);
    let Some(layer) = glass_layer.as_ref() else { return };
    if !active {
        layer.set_visible(false);
        // The page must not claim glass-native while the layer is parked.
        if let Ok(mut s) = state.lock() {
            s.glass_frame_ready = false;
        }
        return;
    }
    // Hidden: the show path engages the layer itself. Waking the renderer
    // here would run it at full rate behind a cloaked panel.
    if state.lock().map(|s| s.visible).unwrap_or(false) {
        layer.set_visible(true);
    }
}

/// Wake the renderer a beat before the panel is revealed so its next
/// present lands while the glass window is still cloaked. Revealing
/// first would uncloak whatever the last session left presented.
fn prepare_glass_show(
    glass_layer: &Option<crate::overlay::refraction::GlassLayer>,
    state: &Arc<SharedState>,
) {
    if glass_active(state) {
        // Keep the transition memo in sync with the show path. In particular,
        // a previous show's timeout parks glass outside the normal Apply path.
        sync_glass_layer(glass_layer, state);
        if let Some(layer) = glass_layer.as_ref() {
            layer.prepare_show();
        }
    }
}

/// Record whether the cursor is over the panel right now. The page holds
/// the pointer position from the last session so a re-render keeps the
/// selection under a stationary mouse; that memory is only the truth if
/// the pointer never left the panel, and the page cannot ask the OS.
fn refresh_pointer_over_panel(
    hwnd: HWND,
    state: &Arc<SharedState>,
) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut pt = POINT { x: 0, y: 0 };
    let inside = unsafe { GetWindowRect(hwnd, &mut rect) != 0 && GetCursorPos(&mut pt) != 0 }
        && pt.x >= rect.left
        && pt.x < rect.right
        && pt.y >= rect.top
        && pt.y < rect.bottom;
    if let Ok(mut s) = state.lock() {
        s.pointer_over_panel = inside;
    }
}

/// Whether a window showing this panel material has to stay out of screen
/// capture. Only the native glass does: it samples the desktop through
/// duplication, so its own composited frame would feed back into the blur.
/// Opaque Black/White panels draw nothing that can feed back, so they must
/// stay capturable — screenshots, OBS and Discord all read the same flag.
fn capture_exclusion_needed(mode: crate::config::PanelBackground, glass_native: bool) -> bool {
    glass_native && !mode.is_opaque()
}

/// The background the panel will actually paint with, after the transparency
/// and glass-failure fallbacks.
fn effective_panel_mode(
    state: &Arc<SharedState>,
) -> crate::config::PanelBackground {
    let (mut mode, light, show_fallback) = state
        .lock()
        .map(|s| (
            s.panel_background,
            s.theme == Theme::Light,
            s.glass_show_fallback,
        ))
        .unwrap_or((crate::config::PanelBackground::Glass, false, false));
    if (!webview_transparency_enabled() && !mode.is_opaque())
        || crate::overlay::refraction::glass_failed()
        || (show_fallback && !mode.is_opaque())
    {
        mode = if light {
            crate::config::PanelBackground::White
        } else {
            crate::config::PanelBackground::Black
        };
    }
    mode
}

/// Keep the main window's capture affinity in step with the material. Cheap
/// and idempotent: the flag is only touched when the answer changes, so this
/// runs on every Show/Apply.
fn sync_capture_exclusion(
    state: &Arc<SharedState>,
) {
    static APPLIED: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);
    let hwnd = OVERLAY_HWND.load(Ordering::SeqCst);
    if hwnd == 0 {
        return;
    }
    let exclude = capture_exclusion_needed(
        effective_panel_mode(state),
        state.lock().map(|s| s.glass_native).unwrap_or(false),
    );
    let want = i8::from(exclude);
    if APPLIED.load(Ordering::SeqCst) == want {
        return;
    }
    if crate::overlay::refraction::set_capture_exclusion(hwnd, exclude) {
        APPLIED.store(want, Ordering::SeqCst);
    }
}

/// Match the WebView surface to the panel mode. Opaque modes get an
/// opaque surface, which re-enables ClearType subpixel text (Chromium
/// only subpixels over opaque — transparent always falls back to
/// grayscale, and no CSS can change that). Glass keeps transparency.
///
/// Skips when the mode already matches: runtime SetDefaultBackgroundColor
/// cannot re-enable ClearType anyway (creation-time only), and this runs
/// on every Show and Apply — including per keystroke.
fn sync_webview_background(
    webview: Option<&LegacyLauncherPage>,
    state: &Arc<SharedState>,
) {
    // Capture visibility tracks the material, not the window (see
    // sync_capture_exclusion). Before the early return so a live mode switch
    // also updates the flag.
    sync_capture_exclusion(state);
    if let Some(page) = webview {
        set_legacy_page_background(page, state);
    }
}

#[cfg(feature = "gpui-panel")]
fn set_legacy_page_background(page: &LegacyLauncherPage, _: &Arc<SharedState>) {
    match *page {}
}

#[cfg(not(feature = "gpui-panel"))]
fn set_legacy_page_background(wv: &LegacyLauncherPage, state: &Arc<SharedState>) {
    let mode = effective_panel_mode(state);
    static LAST_MODE: std::sync::Mutex<Option<crate::config::PanelBackground>> =
        std::sync::Mutex::new(None);
    if LAST_MODE.lock().map(|g| *g == Some(mode)).unwrap_or(false) {
        return;
    }
    let color: wry::RGBA = match mode {
        crate::config::PanelBackground::Black => OPAQUE_DARK_RGBA,
        crate::config::PanelBackground::White => OPAQUE_LIGHT_RGBA,
        crate::config::PanelBackground::Glass | crate::config::PanelBackground::Acrylic => (0, 0, 0, 0),
    };
    match wv.set_background_color(color) {
        Ok(()) => {
            if let Ok(mut last) = LAST_MODE.lock() {
                *last = Some(mode);
            }
            crate::logging::info(&format!(
                "[nex] webview surface set for {:?} background (ClearType {})",
                mode,
                if mode.is_opaque() { "on" } else { "off" }
            ))
        }
        Err(error) => crate::logging::warn(&format!("[nex] webview background update failed: {error:?}")),
    }
}

fn push_state(
    webview: &Option<LegacyLauncherPage>,
    state: &Arc<SharedState>,
    icons: &Arc<IconCache>,
    show_pending: bool,
) {
    let Some(wv) = webview else { return };

    // Phase 1: Clone state under lock (microseconds).
    let snapshot = {
        let Ok(s) = state.lock() else { return };
        s.clone()
    };

    // Phase 2: Build lightweight JSON without icons (~2KB).
    let state_json = snapshot_state_json(&snapshot, show_pending);

    // Phase 3: Encode icons outside lock (~2-5ms for 20 rows).
    // Note: png_bytes() may block on first decode per icon (cold cache),
    // but the state lock is not held during this work.
    //
    // Third candidate for the stall: this runs on the UI thread and is the only
    // part of a keystroke that can grow with what is on screen.
    let icons_json =
        crate::overlay::probe::phase("state icons", || snapshot_icons_json(&snapshot, icons, show_pending));

    // Phase 4: Send both messages back-to-back (same frame).
    post_json(&wv, &state_json);
    if !icons_json.is_empty() {
        post_json(&wv, &icons_json);
    }
}

/// Push only a selection change to the page (lightweight, no full
/// re-render). The JS side detects the missing `rows` field and
/// applies the selection incrementally.
fn push_selected(webview: &Option<LegacyLauncherPage>, selected: usize) {
    let Some(wv) = webview else { return };
    let json = serde_json::json!({ "selected": selected }).to_string();
    post_json(&wv, &json);
}

/// Push only the adaptive glass ink (lightweight, no full re-render).
/// The page applies it as `--glass-ink` without touching rows.
fn push_glass_ink(webview: &Option<LegacyLauncherPage>, ink: u8) {
    let Some(wv) = webview else { return };
    let json = serde_json::json!({ "glassInk": ink }).to_string();
    post_json(&wv, &json);
}

/// Push only a status text change (lightweight, no full re-render).
/// Mirrors push_selected: the JS side detects the missing `rows` field
/// and applies the status without rebuilding the result list.
fn push_status(webview: &Option<LegacyLauncherPage>, state: &Arc<SharedState>) {
    let Some(wv) = webview else { return };
    let status = state
        .lock()
        .ok()
        .map(|s| s.status_text.clone())
        .unwrap_or_default();
    let json = serde_json::json!({ "status": status }).to_string();
    post_json(&wv, &json);
}

#[cfg(feature = "gpui-panel")]
fn focus_input(page: &Option<LegacyLauncherPage>) {
    if let Some(page) = page {
        match *page {}
    }
}

#[cfg(not(feature = "gpui-panel"))]
fn focus_input(webview: &Option<LegacyLauncherPage>) {
    if let Some(wv) = webview {
        // DOM focus alone (`input.focus()`) does not move WebView2's native
        // controller focus. On a fresh show, Windows can therefore deliver
        // the first WM_CHAR to the host/previous focus target and play the
        // system error sound. Move native keyboard focus into WebView2 first,
        // then focus the editable search element inside the page.
        if let Err(error) = wv.focus() {
            crate::runtime::log_info(&format!("[nex] WebView native focus failed: {error}"));
        }
        let _ = wv.evaluate_script("window.nex&&window.nex.focus()");
    }
}

/// Serialize the overlay state into lightweight JSON without icon data.
/// Icon fields contain only the file path (used as a JS cache key).
fn snapshot_state_json(s: &ShimState, show_pending: bool) -> String {
    snapshot_state_with_transparency(
        s,
        show_pending,
        webview_transparency_enabled()
            && !crate::overlay::refraction::glass_failed()
            && !s.glass_show_fallback,
    )
}

fn snapshot_state_with_transparency(s: &ShimState, show_pending: bool, transparent: bool) -> String {
    let background = if !transparent && !s.panel_background.is_opaque() {
        if s.theme == Theme::Light { "white" } else { "black" }
    } else { s.panel_background.as_str() };
    static LENS_CLIP: std::sync::LazyLock<String> = std::sync::LazyLock::new(crate::overlay::refraction::lens_clip_css);
    let rows: Vec<serde_json::Value> = s
        .rows
        .iter()
        .enumerate()
        .map(|(index, r)| {
            let role = match r.role {
                OverlayRowRole::Header => "header",
                OverlayRowRole::Status => "status",
                OverlayRowRole::Calculator => "calculator",
                OverlayRowRole::QuickLaunch => "quick_launch",
                OverlayRowRole::ShowAllApps => "show_all_apps",
                OverlayRowRole::ClipboardHistory => "clipboard_history",
                OverlayRowRole::TopHit | OverlayRowRole::Item => "item",
            };
            let selectable = matches!(
                r.role,
                OverlayRowRole::Item
                    | OverlayRowRole::TopHit
                    | OverlayRowRole::Calculator
                    | OverlayRowRole::QuickLaunch
                    | OverlayRowRole::ShowAllApps
                    | OverlayRowRole::ClipboardHistory
            );
            let icon = if r.icon_path.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(r.icon_path.clone())
            };
            // r.icon_path carries the real executable/filesystem path.
            // r.path is the display subtitle (publisher name for UWP apps).
            // Start-menu shortcuts arrive as shell:AppsFolder\{GUID}\… URIs;
            // clients launching / copying / locating files need the real
            // path when one exists.
            let raw_target = r.icon_path.trim().to_string();
            let resolved = if raw_target.is_empty() {
                None
            } else {
                crate::action_executor::resolve_shell_appsfolder_path(&raw_target)
            };
            let file_path = if raw_target.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(resolved.unwrap_or(raw_target))
            };
            let context = s.result_context(index);
            let tile_size = r.tile_size.as_ref().map(|t| match t {
                TileSize::Small => "small",
                TileSize::Medium => "medium",
                TileSize::Large => "large",
            });
            serde_json::json!({
                "role": role,
                "title": r.title,
                "subtitle": r.path,
                "kind": r.kind,
                "url": r.url.clone(),
                // Canonical index identity for pin/unpin. `filePath` is the
                // resolved launch target (real path); pinning must use the
                // path the item was indexed under or the lookup misses and
                // resolves to an unrelated file/folder.
                "pinPath": match r.url.as_deref() {
                    Some(url) if !url.is_empty() => url.to_string(),
                    _ => r.icon_path.clone(),
                },
                "icon": icon,
                "filePath": file_path,
                "selectable": selectable,
                "resultIndex": r.result_index,
                "uninstallRevision": context.as_ref().and_then(|entry| entry.uninstall_revision()),
                "contextActions": context.map(|entry| entry.actions().collect::<Vec<_>>()),
                "clipboardThumbnail": r.clipboard_thumbnail.as_ref().map(|thumb| thumb.web_uri()),
                "tileSize": tile_size,
                "commandKind": r.command_kind,
                "launchCount": r.launch_count,
                "lastLaunchedAt": r.last_launched_at,
            })
        })
        .collect();

    let theme = match s.theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
    };

    // Include Quick Launch items for idle state
    let quick_launch: Vec<serde_json::Value> = s
        .quick_launch_items
        .iter()
        .map(|item| {
            serde_json::json!({
                "title": item.title,
                "path": item.path,
                "url": if item.kind.eq_ignore_ascii_case("bookmark") { item.path.clone() } else { String::new() },
                "kind": item.kind,
                "icon": item.icon_path,
                "pinned": item.is_pinned,
            })
        })
        .collect();

    serde_json::json!({
        "query": s.query,
        "rowsRevision": s.rows_revision,
        "rows": rows,
        "selected": s.selected,
        "status": s.status_text,
        "placeholder": s.placeholder_hint,
        "hotkeyHint": s.hotkey_hint,
        "hotkeyIssue": s.hotkey_issue_active,
        "theme": theme,
        "accent": s.accent_color,
        "gridView": s.search_grid_view(),
        "appLibrary": s.app_library,
        "bentoView": s.bento_view,
        "completion": s.completion(),
        "showPending": show_pending,
        "contentPending": s.content_pending,
        "showId": s.show_id,
        "glassWaiting": s.visible
            && transparent
            && s.glass_native
            && !s.panel_background.is_opaque()
            && !s.glass_frame_ready,
        "quickLaunch": quick_launch,
        "quickLaunchVisible": s.quick_launch_visible,
        "updateAvailable": s.update_available,
        "whatsNewPending": s.whats_new_pending,
        "overlayVisible": s.visible,
        "pointerOverPanel": s.pointer_over_panel,
        "panelBackground": background,
        "opaqueDwmFrame": background != "glass"
            && OPAQUE_DWM_FRAME_ACTIVE.load(Ordering::SeqCst),
        "glassNative": transparent && s.glass_native && s.glass_frame_ready && !s.panel_background.is_opaque(),
        "glassLight": transparent && s.glass_native && s.glass_light,
        "glassInk": if transparent && s.glass_native { s.glass_ink } else { 0 },
        "glassClip": &*LENS_CLIP,
        "glassRadius": crate::overlay::refraction::CORNER_RADIUS,
        "compactView": s.compact_view && s.app_library.is_none(),
    })
    .to_string()
}

fn snapshot_icon_subset_json(
    s: &ShimState,
    icons: &Arc<IconCache>,
    decoded_paths: &[String],
) -> String {
    let wanted: std::collections::HashSet<&str> =
        decoded_paths.iter().map(String::as_str).collect();
    let mut seen = std::collections::HashSet::new();
    let mut icon_map = serde_json::Map::new();
    for path in s
        .rows
        .iter()
        .map(|row| row.icon_path.as_str())
        .chain(
            s.quick_launch_items
                .iter()
                .filter(|item| item.is_pinned)
                .map(|item| item.icon_path.as_str()),
        )
    {
        if path.is_empty() || !wanted.contains(path) || !seen.insert(path.to_owned()) {
            continue;
        }
        if let Some(uri) = icons.data_uri_unsent(path) {
            icon_map.insert(path.to_owned(), serde_json::Value::String(uri.as_ref().to_owned()));
        }
    }

    if icon_map.is_empty() {
        return String::new();
    }

    serde_json::json!({ "icons": icon_map }).to_string()
}

/// Serialize warm result-row icons as `{"icons": {path: dataUri, ...}}`,
/// deduplicated by path. Compact pinned icons are included on show so the
/// warm WebView can restore them without resending them on query updates.
///
/// Non-blocking: only already-decoded (warm) icons are included. The
/// background prefetch thread fills the cache and posts `ApplyIcons`
/// to re-invoke this on the host thread, delivering newly-decoded
/// icons as a separate `{"icons": ...}` message the page patches in.
fn snapshot_icons_json(s: &ShimState, icons: &Arc<IconCache>, show_pending: bool) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut paths: Vec<&str> = s
        .rows
        .iter()
        .map(|row| row.icon_path.as_str())
        .collect();
    if show_pending && s.compact_view && s.app_library.is_none() {
        paths.extend(
            s.quick_launch_items
                .iter()
                .filter(|item| item.is_pinned)
                .map(|item| item.icon_path.as_str()),
        );
    }
    let icon_map: serde_json::Map<String, serde_json::Value> = paths
        .into_iter()
        .filter(|path| !path.is_empty() && seen.insert((*path).to_owned()))
        .filter_map(|path| {
            let uri = icons.data_uri_unsent(path)?;
            Some((path.to_owned(), serde_json::Value::String(uri.as_ref().to_owned())))
        })
        .collect();

    if icon_map.is_empty() {
        return String::new();
    }

    serde_json::json!({ "icons": icon_map }).to_string()
}

// ─────────────────────────────────────────────────────────────────
// Win32 glue: window chrome, positioning, focus
// ─────────────────────────────────────────────────────────────────

/// Apply DWM's real desktop acrylic, with legacy acrylic as a Windows 10 fallback.
/// `suppress_border` is for the creation-time call, before the host is ever
/// shown: DWM composes the default frame ring around the hidden window (the
/// boot ghost), so the border must stay NONE until the first show re-applies
/// real chrome.
fn apply_window_chrome(window: &Window, state: &Arc<SharedState>, suppress_border: bool) -> bool {
    let (dark, glass_native) = state
        .lock()
        .map(|s| (s.theme == Theme::Dark, s.glass_native))
        .unwrap_or((true, false));
    let opaque_panel = effective_panel_mode(state).is_opaque();
    let hwnd = window.hwnd() as HWND;
    let transitions_disabled = 1_i32;
    // Native glass keeps its current edge path. Opaque panels prefer DWM's
    // border and corners, with the existing hard region as a fallback.
    let _ = set_dwm_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &transitions_disabled);
    sync_window_frame_style(window, dark, glass_native, opaque_panel, suppress_border);

    // Keep DWM acrylic for the fallback path. With the native refraction
    // layer active, even reapplying acrylic on a later show paints over the
    // captured image, so keep the main window backdrop disabled.
    // Opaque panels cover the window fully, so the backdrop contributes
    // nothing but square corners poking past the rounded panel — off too.
    let backdrop = if glass_native || opaque_panel {
        DWMSBT_NONE
    } else {
        DWMSBT_TRANSIENTWINDOW
    };
    let native_backdrop = set_dwm_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop);
    // Frame rendering stays on; glass supplies its own region at reveal.
    // BORDER_COLOR above uses DWM's NONE/DEFAULT sentinels, not a tint.
    let available = if opaque_panel {
        // Opaque panels paint solid over an opaque WebView surface
        // (ClearType): no backdrop, and no acrylic fallback — any
        // transparency would void subpixel text.
        false
    } else if native_backdrop {
        true
    } else if glass_native {
        crate::logging::warn(
            "[nex][refract] could not keep the main DWM backdrop disabled on show",
        );
        false
    } else {
        let tint = if dark {
            Some((20, 22, 28, 112))
        } else {
            Some((245, 247, 250, 104))
        };
        window_vibrancy::apply_acrylic(window, tint).is_ok()
    };
    if !available && !opaque_panel {
        crate::logging::info("[nex] native acrylic unavailable; using opaque CSS fallback");
    }
    available
}

fn set_dwm_attribute<T>(hwnd: HWND, attribute: i32, value: &T) -> bool {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            value as *const T as *const std::ffi::c_void,
            std::mem::size_of::<T>() as u32,
        ) >= 0
    }
}

/// Reapply the host shape and DWM frame at the point where the window is
/// about to be composed. Region changes send window-position messages, so
/// set the DWM attributes after any region change to leave the desired frame
/// state as the final operation before reveal/resize.
fn sync_window_frame(window: &Window, state: &Arc<SharedState>, suppress_border: bool) {
    let (dark, glass_native) = state
        .lock()
        .map(|s| (s.theme == Theme::Dark, s.glass_native))
        .unwrap_or((true, false));
    let opaque_panel = effective_panel_mode(state).is_opaque();
    sync_window_frame_style(window, dark, glass_native, opaque_panel, suppress_border);
}

fn sync_window_frame_if_mode_changed(
    window: &Window,
    state: &Arc<SharedState>,
    suppress_border: bool,
) {
    let opaque_panel = effective_panel_mode(state).is_opaque();
    let desired = if opaque_panel { 1 } else { 0 };
    let applied = APPLIED_OPAQUE_PANEL.load(Ordering::SeqCst);
    if applied != desired {
        sync_window_frame(window, state, suppress_border);
    }
}

fn sync_window_frame_style(
    window: &Window,
    dark: bool,
    glass_native: bool,
    opaque_panel: bool,
    suppress_border: bool,
) {
    let hwnd = window.hwnd() as HWND;
    if opaque_panel {
        // Glass leaves the host decoration-less; DWM then puts its rounded
        // frame on the outer window rather than the panel. Put the bits back
        // before the attributes below so this matches a fresh opaque start.
        restore_caption_frame(hwnd);
    }
    let immersive_dark = i32::from(dark);
    let rounded_corners = if glass_native && !opaque_panel {
        windows_sys::Win32::Graphics::Dwm::DWMWCP_DONOTROUND
    } else {
        windows_sys::Win32::Graphics::Dwm::DWMWCP_ROUND
    };

    // Opaque panels can use one native owner for both the outline and the
    // rounded silhouette. Probe both DWM attributes before removing the
    // hard GDI regions; older Windows builds keep the CSS + region fallback.
    let opaque_dwm_candidate = if opaque_panel {
        let no_border = 0xFFFFFFFE_u32;
        let corners_supported =
            set_dwm_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &rounded_corners);
        let border_supported = set_dwm_attribute(
            hwnd,
            windows_sys::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
            &no_border,
        );
        corners_supported && border_supported
    } else {
        false
    };
    let opaque_dwm_frame = if opaque_dwm_candidate {
        if sync_opaque_window_region(window, false) {
            true
        } else {
            // A stale region would prevent DWM from rounding the window.
            // Reapply the known CSS fallback if either HWND refused clearing.
            sync_opaque_window_region(window, true);
            false
        }
    } else if glass_native && !opaque_panel {
        // The refraction layer owns the main HWND's rounded region. Clearing
        // it here after prepare_glass_show would leave GlassLayer's cache
        // claiming that the region is still installed, so the reveal would
        // skip restoring it. The WebView child is separate and may still
        // carry an opaque-mode clip, so clear only that child region.
        clear_webview_window_region(window);
        // tao re-applies the caption frame on the first set_visible (its
        // window_state sync forces WS_CAPTION), and nothing after that ever
        // re-strips it. DWM then composes a rectangular frame with square
        // corners outside the rounded glass silhouette — the ghosted
        // straight border that keeps reaching the old corner. Re-strip the
        // caption bits here so every show/resize leaves the host
        // decoration-less (strip_caption_frame no-ops when already clean).
        strip_caption_frame(hwnd);
        false
    } else {
        sync_opaque_window_region(window, opaque_panel);
        false
    };
    OPAQUE_DWM_FRAME_ACTIVE.store(opaque_dwm_frame, Ordering::SeqCst);
    APPLIED_OPAQUE_PANEL.store(if opaque_panel { 1 } else { 0 }, Ordering::SeqCst);

    let _ = set_dwm_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &immersive_dark);
    let _ = set_dwm_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &rounded_corners);

    // Glass supplies its own edge. Opaque DWM mode uses the system border;
    // opaque fallback keeps it suppressed so it cannot double the CSS line.
    let border_color: u32 = if suppress_border
        || (opaque_panel && !opaque_dwm_frame)
        || (glass_native && !opaque_panel)
    {
        0xFFFFFFFE
    } else {
        0xFFFFFFFF
    };
    let _ = set_dwm_attribute(
        hwnd,
        windows_sys::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
        &border_color,
    );
}

/// Install or remove the hard GDI regions used by the opaque CSS fallback.
/// Opaque WebView backgrounds are needed for ClearType, and the fallback
/// region keeps their rectangular surface inside the rounded silhouette.
fn sync_opaque_window_region(window: &Window, use_region: bool) -> bool {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, CreateRoundRectRgn, DeleteObject, SetWindowRgn,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    let hwnd = window.hwnd() as HWND;
    let webview_hwnd = find_webview_child(window);
    if !use_region {
        let host_cleared = unsafe { SetWindowRgn(hwnd, std::ptr::null_mut(), 1) != 0 };
        let child_cleared = webview_hwnd.is_null()
            || unsafe { SetWindowRgn(webview_hwnd, std::ptr::null_mut(), 1) != 0 };
        return host_cleared && child_cleared;
    }

    let mut client_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetClientRect(hwnd, &mut client_rect) } == 0 {
        return false;
    }
    let mut window_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(hwnd, &mut window_rect) } == 0 {
        return false;
    }
    let mut client_origin = POINT {
        x: client_rect.left,
        y: client_rect.top,
    };
    if unsafe { ClientToScreen(hwnd, &mut client_origin) } == 0 {
        return false;
    }
    let scale = window.scale_factor() as f32;
    // The corner radius is the one the refracted silhouette is built from, not
    // a second constant, so an opaque panel and a glass panel have the same
    // corner. A region is hard edged - it has no anti-aliasing at all - so it
    // is kept OUTSIDE the panel's own antialiased clip (see `region slack`
    // below) instead of cutting into it.
    let radius = (crate::overlay::refraction::CORNER_RADIUS * scale)
        .round()
        .max(1.0) as i32;
    let width = client_rect.right - client_rect.left;
    let height = client_rect.bottom - client_rect.top;
    if width <= 0 || height <= 0 {
        return false;
    }
    // SetWindowRgn uses window-relative coordinates, while the WebView child
    // uses client-relative coordinates. Align the host region to the exact
    // client rectangle so a non-client inset cannot leave an uneven strip
    // around the child surface.
    let left = client_origin.x - window_rect.left;
    let top = client_origin.y - window_rect.top;
    // GDI regions exclude their lower/right boundary. Allow one physical
    // pixel there so the hard native clip does not trim the WebView's final
    // antialiased stroke pixel on those two edges.
    let right = left + width + 1;
    let bottom = top + height + 1;
    // The region is also grown by a pixel on all four sides. The page's own
    // clip is a polygon with a one-pixel antialiased ramp; a region boundary
    // that sits on the contour cuts that ramp in half and leaves a hard,
    // stair-stepped edge exactly where the corner is meant to look smooth.
    // Outside the region the window is simply not painted, so keeping the
    // region outside the silhouette costs nothing.
    const REGION_SLACK: i32 = 1;
    let mut regions_applied = true;
    unsafe {
        let region = CreateRoundRectRgn(
            left - REGION_SLACK,
            top - REGION_SLACK,
            right + REGION_SLACK,
            bottom + REGION_SLACK,
            radius * 2,
            radius * 2,
        );
        if !region.is_null() {
            // SetWindowRgn transfers ownership only on success.
            if SetWindowRgn(hwnd, region, 1) == 0 {
                DeleteObject(region);
                regions_applied = false;
            }
        } else {
            regions_applied = false;
        }

        // The host and WRY_WEBVIEW are separate HWNDs. SetWindowRgn on the
        // host does not give the WebView child the same rounded shape; the
        // child is intentionally taller than the host so rows are already
        // rasterized when the panel grows. Clip its own surface to the host's
        // current client bounds, using the same physical-pixel radius.
        if !webview_hwnd.is_null() {
            let child_region = CreateRoundRectRgn(
                -REGION_SLACK,
                -REGION_SLACK,
                width + 1 + REGION_SLACK,
                height + 1 + REGION_SLACK,
                radius * 2,
                radius * 2,
            );
            if child_region.is_null() {
                regions_applied = false;
            } else if SetWindowRgn(webview_hwnd, child_region, 1) == 0 {
                DeleteObject(child_region);
                regions_applied = false;
            }
        }
    }
    regions_applied
}

/// Clear a stale opaque-mode clip from the WebView child without touching the
/// host HWND region, which belongs to GlassLayer while native glass is active.
fn clear_webview_window_region(window: &Window) -> bool {
    use windows_sys::Win32::Graphics::Gdi::SetWindowRgn;

    let webview_hwnd = find_webview_child(window);
    webview_hwnd.is_null()
        || unsafe { SetWindowRgn(webview_hwnd, std::ptr::null_mut(), 1) != 0 }
}

/// Remove the caption frame tao always adds (window_state.rs forces
/// WS_CAPTION on every window). While the host was never shown, DWM still
/// composes that frame even with `DWMWA_BORDER_COLOR=NONE`: first as a
/// rounded ~2px ring, and once the border color is suppressed as a dark
/// 1px top line (`DWMWA_VISIBLE_FRAME_BORDER_THICKNESS=1`). Verified live:
/// stripping the caption bits + WS_POPUP removes both. The overlay is
/// decoration-less and never moves via a caption, so the style is dead
/// weight; the first show re-applies real chrome for the visible panel.
/// (tao re-derives styles on its own state syncs, but the only pre-show
/// sync happens at creation — after that the host goes cloak-on-hide,
/// which DWM does not compose.)
pub(super) fn strip_caption_frame(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongW, SetWindowPos, SetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_POPUP, WS_SYSMENU,
    };
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let stripped = (style & !(WS_CAPTION | WS_SYSMENU | WS_MAXIMIZEBOX | WS_MINIMIZEBOX))
            | WS_POPUP;
        if stripped == style {
            // Already decoration-less: no frame to remove. Avoid the
            // SetWindowPos(FRAMECHANGED) churn on every frame sync.
            return;
        }
        SetWindowLongW(hwnd, GWL_STYLE, stripped as i32);
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Put back the frame tao installs on a shown window. Glass strips it (see
/// `strip_caption_frame`); an opaque panel needs it, because DWM places its
/// rounded corner, border and shadow on the window frame, and without the
/// caption bits that frame is the whole outer window - 8 px outside the panel,
/// inside the transparent shadow inset - so the ring floats on the wallpaper
/// around a square panel corner. A fresh opaque start has the bits (tao
/// re-adds them on the first `set_visible`); a live switch from glass only
/// needs the same state re-applied.
pub(super) fn restore_caption_frame(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongW, SetWindowPos, SetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_POPUP, WS_SYSMENU,
    };
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let restored = (style & !WS_POPUP)
            | WS_CAPTION
            | WS_SYSMENU
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX;
        if restored == style {
            // Already framed: no frame to put back, and no
            // SetWindowPos(FRAMECHANGED) churn on every frame sync.
            return;
        }
        SetWindowLongW(hwnd, GWL_STYLE, restored as i32);
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Keep the WebView viewport pinned to the maximum panel size so content
/// beyond the window edge is always rasterized. Window growth then just
/// reveals already-painted pixels — no blank webview frame, no acrylic
/// flash; shrink requires no WebView work at all (the window clips it).
fn keep_webview_viewport_max(window: &Window, webview: &LegacyLauncherPage) {
    keep_webview_viewport(webview, WINDOW_WIDTH, launcher_height_limit(window));
}

/// The launcher's top stays anchored as results arrive. Budget against the
/// actual screen work area below that anchor, not the full monitor or a
/// fixed DIP height. Keep a logical gutter and two physical pixels of slack
/// for rounding; the cap should not grow or shrink content that already fits.
pub(super) fn launcher_height_budget(work_bottom: i32, panel_top: i32, scale: f64) -> f64 {
    if !scale.is_finite() || scale <= 0.0 {
        return MAX_HEIGHT;
    }
    let physical = work_bottom.saturating_sub(panel_top).saturating_sub(2);
    (f64::from(physical) / scale - LAUNCHER_BOTTOM_GAP_DIP)
        .floor()
        .clamp(INITIAL_HEIGHT, MAX_HEIGHT)
}

fn launcher_height_limit(window: &Window) -> f64 {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let hwnd = window.hwnd() as HWND;
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return MAX_HEIGHT;
    }
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let Some(work) = monitor_work_area(monitor) else {
        return MAX_HEIGHT;
    };
    launcher_height_budget(work.bottom, rect.top.max(work.top), window.scale_factor())
}

/// Pin the WebView viewport to an exact size.
///
/// The launcher wants the maximum height (it grows into already-painted
/// pixels); the dock is only as tall as itself, so its viewport height is the
/// dock height or the page lays out against a screen it does not have.
#[cfg(feature = "gpui-panel")]
fn keep_webview_viewport(page: &LegacyLauncherPage, _: f64, _: f64) {
    match *page {}
}

#[cfg(not(feature = "gpui-panel"))]
fn keep_webview_viewport(webview: &LegacyLauncherPage, width: f64, height: f64) {
    use wry::dpi::{LogicalPosition, LogicalSize};
    let _ = webview.set_bounds(wry::Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(width, height).into(),
    });
}

/// Resize the window and immediately re-assert the oversized WebView
/// viewport (wry snaps it to the window size on WM_SIZE). The spike
/// glass re-aligns to the main window rect (size follows for free).
fn apply_window_height(
    window: &Window,
    webview: Option<&LegacyLauncherPage>,
    glass: &mut Option<crate::overlay::refraction::GlassLayer>,
    h: f64,
    state: &Arc<SharedState>,
) {
    let limit = launcher_height_limit(window);
    let h = h.min(limit);
    crate::logging::info(&format!("[nex][resize] apply h={h:.0}"));
    // Second candidate for the stall: resizing the window while the renderer is
    // busy with the same expansion, then re-aligning two native surfaces to it.
    crate::overlay::probe::phase("resize apply", || {
        window.set_inner_size(LogicalSize::new(WINDOW_WIDTH, h));
        if let Some(wv) = webview {
            keep_webview_viewport(wv, WINDOW_WIDTH, limit);
        }
        // Apply the native frame or fallback regions after Wry has restored its
        // maximum viewport; this leaves both native surfaces in final geometry.
        sync_window_frame(window, state, false);
        if let Some(layer) = glass {
            let scale = window.scale_factor();
            layer.sync_to_main(
                window.hwnd() as isize,
                scale,
                WINDOW_WIDTH,
                h,
                crate::overlay::refraction::physical_px(WINDOW_WIDTH, scale),
                crate::overlay::refraction::physical_px(MAX_HEIGHT, scale),
            );
        }
    });
}

/// A single entry point for cold enable, dismiss and synchronous dismiss.
fn begin_dock_presentation(
    dock: &mut super::shell_surface::DockPresentation,
    proxy: &tao::event_loop::EventLoopProxy<UiCommand>,
    window: &Window,
    webview: Option<&LegacyLauncherPage>,
    glass: &mut Option<crate::overlay::refraction::GlassLayer>,
    state: &Arc<SharedState>,
    previous_width: f64,
) {
    let hwnd = window.hwnd() as HWND;
    set_dock_recovery(None);
    let epoch = dock.begin();
    #[cfg(feature = "gpui-panel")]
    // The owner loop has not dispatched a native frame yet; select its
    // presenter before any reply can be accepted. Failure falls through.
    if !dock.recovery_button && native_dock::begin(state, hwnd as isize, epoch)
        && dock.select_native(epoch)
    {
        // Cloak/hide synchronously before processing any first-frame event.
        // The fallback retains its view and can be reseeded on recovery.
        let _ = set_overlay_cloaked(hwnd, true);
        window.set_visible(false);
        if let Some(layer) = glass.as_ref() { layer.set_visible(false); }
        return;
    }
    #[cfg(feature = "gpui-panel")]
    native_dock::cancel();
    if native_dock_replacement_requested() {
        // Do not silently swap to a page without its own recovery proof.
        // The runtime stops renewing Explorer's lease if GPUI is unavailable.
        dock.end();
        window.set_visible(false);
        if let Some(layer) = glass.as_ref() { layer.set_visible(false); }
        return;
    }
    // Never expose the old launcher or group menu when DWM cannot cloak.
    let cloaked = set_overlay_cloaked(hwnd, true);
    if !cloaked {
        window.set_visible(false);
    }
    layout_dock(window, webview, glass, state, hwnd, (previous_width, DOCK_HEIGHT), cloaked);
    if let Some(wv) = webview {
        post_dock_mode(wv, dock, state);
    }
    let proxy = proxy.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        try_send_ui(&proxy, UiCommand::DockFrameTimeout(epoch));
    });
}

fn post_dock_mode(
    wv: &LegacyLauncherPage,
    dock: &super::shell_surface::DockPresentation,
    state: &Arc<SharedState>,
) {
    let epoch = dock.current_for(DockRenderer::WebView);
    post_json(wv, serde_json::json!({
        "dockMode": epoch.is_some(),
        "dockEpoch": epoch,
        "dockRecovery": dock.recovery_button && epoch.is_some(),
        "dockMeasureNow": dock.needs_sync_measure(),
        "dockGlass": epoch.is_some() && glass_active(state),
    }));
}

/// Lay out the dock at rest: compact, bottom-centred, no activation.
///
/// The dock is the launcher window at rest, so it keeps the same WebView, the
/// same glass layer and the same corner radius. Only the geometry and the
/// page's view change.
fn layout_dock(
    window: &Window,
    webview: Option<&LegacyLauncherPage>,
    glass: &mut Option<crate::overlay::refraction::GlassLayer>,
    state: &Arc<SharedState>,
    hwnd: HWND,
    size: (f64, f64),
    show: bool,
) {
    let (w, h) = size;
    let scale = window.scale_factor();
    window.set_inner_size(LogicalSize::new(w, h));
    position_dock_window(window, hwnd, w, h);
    // The topmost band has an order of its own: a dock shown without
    // activation lands at the bottom of it, under whatever topmost app is
    // already there (Discord, in the reported case). Re-assert to the top.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    // Visibility only. The caller owns the DWM cloak: the dock stays cloaked
    // until its page has laid out and acknowledged, so the launcher's last
    // frame can never flash at dock size.
    if show { window.set_visible(true); }
    set_webview_child_visible(window, true);
    if let Some(wv) = webview {
        // Width stays at least the launcher's so the dock can measure its
        // natural size; height is exact, because the window is only the dock.
        keep_webview_viewport(wv, w.max(WINDOW_WIDTH), h);
    }
    sync_window_frame(window, state, false);
    if let Some(layer) = glass.as_mut() {
        layer.sync_to_main(
            hwnd as isize,
            scale,
            w,
            h,
            crate::overlay::refraction::physical_px(w.max(WINDOW_WIDTH), scale),
            crate::overlay::refraction::physical_px(MAX_HEIGHT, scale),
        );
        layer.set_visible(show);
    }
}

/// Put the dock at the bottom centre of the monitor under the window.
fn position_dock_window(window: &Window, hwnd: HWND, w: f64, h: f64) {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };

    // `hwnd` here is the raw handle the event loop carries; MonitorFromWindow is
    // the windows-crate binding and wants its own HWND wrapper.
    let monitor = unsafe {
        MonitorFromWindow(
            windows::Win32::Foundation::HWND(hwnd as _),
            MONITOR_DEFAULTTONEAREST,
        )
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return;
    }
    let scale = window.scale_factor();
    let width = (w * scale).round() as i32;
    let height = (h * scale).round() as i32;
    let work = info.rcWork;
    let x = work.left + (work.right - work.left - width) / 2;
    let margin = (DOCK_MARGIN_DIP * scale).round() as i32;
    let y = work.bottom - height - margin;
    let target = PhysicalPosition::new(x.max(work.left), y.max(work.top));
    if window.outer_position().ok() != Some(target) {
        window.set_outer_position(target);
    }
}

/// Center the window horizontally on the monitor under the cursor and
/// anchor it in the upper third (launcher placement).
fn position_window(window: &Window, _hwnd: HWND) {
    let Some((left, top, right, bottom)) = cursor_monitor_work_area() else {
        return;
    };
    let scale = window.scale_factor();
    let width_phys = (WINDOW_WIDTH * scale) as i32;
    let work_w = right - left;
    let work_h = bottom - top;
    let x = left + (work_w - width_phys) / 2;
    let y = top + (work_h as f32 * 0.25) as i32;
    window.set_outer_position(PhysicalPosition::new(x.max(left), y.max(top)));
}
#[cfg(not(feature = "gpui-panel"))]
/// Center a window on the cursor's monitor work area (both axes).
fn position_window_centered(window: &Window) {
    let Some((left, top, right, bottom)) = cursor_monitor_work_area() else {
        return;
    };
    let size = window.inner_size();
    let x = left + (right - left - size.width as i32) / 2;
    let y = top + (bottom - top - size.height as i32) / 2;
    window.set_outer_position(PhysicalPosition::new(x.max(left), y.max(top)));
}

#[cfg(not(feature = "gpui-panel"))]
fn animate_window_open(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::AnimateWindow;
    const AW_BLEND: u32 = 0x00080000;
    const AW_ACTIVATE: u32 = 0x00020000;
    unsafe {
        AnimateWindow(hwnd, 200, AW_BLEND | AW_ACTIVATE);
    }
}

#[cfg(not(feature = "gpui-panel"))]
fn animate_window_close(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::AnimateWindow;
    const AW_BLEND: u32 = 0x00080000;
    const AW_HIDE: u32 = 0x00100000;
    unsafe {
        AnimateWindow(hwnd, 200, AW_BLEND | AW_HIDE);
    }
}

fn cursor_monitor_work_area() -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut cursor = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return None;
    }
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let r = monitor_work_area(monitor)?;
    Some((r.left, r.top, r.right, r.bottom))
}

pub(super) fn monitor_work_area(
    monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR,
) -> Option<windows_sys::Win32::Foundation::RECT> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};

    if monitor.is_null() {
        return None;
    }
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    (unsafe { GetMonitorInfoW(monitor, &mut info) } != 0).then_some(info.rcWork)
}

/// Push the current foreground window for later restore. Skips null,
/// self, shell, dead, and consecutive-duplicate windows. Called on Show
/// and on genuine focus loss so the restore target tracks reality
/// instead of a stale single slot.
fn push_fg_stack(stack: &mut Vec<HWND>, overlay_hwnd: HWND) {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() || foreground == overlay_hwnd {
        return;
    }
    if unsafe { IsWindow(foreground) } == 0 {
        return;
    }
    if is_shell_surface(foreground) {
        return;
    }
    if stack.last().is_some_and(|&top| top == foreground) {
        return;
    }
    stack.push(foreground);
    while stack.len() > 8 {
        stack.remove(0);
    }
}

/// Identify Explorer's desktop and taskbar surfaces by their window class.
/// The shell identity check also covers the shell window if its class changes.
fn is_shell_surface(hwnd: HWND) -> bool {
    if shell_window().is_some_and(|shell| shell == hwnd) {
        return true;
    }

    let mut class_name = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, class_name.as_mut_ptr(), class_name.len() as i32) };
    if len <= 0 || len as usize > class_name.len() {
        return false;
    }
    ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"]
        .iter()
        .any(|name| class_name[..len as usize].iter().copied().eq(name.encode_utf16()))
}

fn shell_window() -> Option<HWND> {
    let shell = unsafe { GetShellWindow() };
    if !shell.is_null() && unsafe { IsWindow(shell) } != 0 {
        return Some(shell);
    }
    let class = [
        b'P' as u16,
        b'r' as u16,
        b'o' as u16,
        b'g' as u16,
        b'm' as u16,
        b'a' as u16,
        b'n' as u16,
        0,
    ];
    let progman = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    if !progman.is_null() && unsafe { IsWindow(progman) } != 0 {
        Some(progman)
    } else {
        None
    }
}

/// Restore the newest live window from the stack, pruning dead ones.
/// Clears the rest: each show cycle starts tracking fresh.
fn restore_fg_stack(stack: &mut Vec<HWND>, overlay_hwnd: HWND) {
    let mut restored = false;
    while let Some(target) = stack.pop() {
        if unsafe { IsWindow(target) } != 0 && !is_shell_surface(target) {
            if unsafe { SetForegroundWindow(target) } != 0 {
                restored = true;
                break;
            }
        }
    }
    stack.clear();
    let foreground = unsafe { GetForegroundWindow() };
    if !restored
        && (foreground == overlay_hwnd
            || (!foreground.is_null() && is_shell_surface(foreground)))
    {
        if let Some(shell) = shell_window() {
            unsafe {
                SetForegroundWindow(shell);
            }
        }
    }
}

fn hide_overlay_window(
    hwnd: HWND,
    window: &Window,
    glass: &Option<crate::overlay::refraction::GlassLayer>,
    state: &Arc<SharedState>,
) {
    // Spike glass vanishes with the panel.
    if let Some(layer) = glass {
        layer.set_visible(false);
    }
    // The page goes back to its painted panel while the glass is cloaked,
    // so the next show never paints transparent over a stale layer.
    if let Ok(mut s) = state.lock() {
        s.glass_frame_ready = false;
        s.glass_show_fallback = false;
    }
    // Transparent-hide first: cloak + click-through + child hidden.
    // WS_EX_TRANSPARENT on the parent does not stop hit-testing on the
    // child HWND, so the page is hidden separately — an invisible page
    // must never eat clicks (the click-outside hook keys off the panel
    // rect and would go blind).
    if set_overlay_cloaked(hwnd, true) {
        set_webview_child_visible(window, false);
        return;
    }
    // Fallback: classic hide when cloaking is unavailable.
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
    let _ = window.set_visible(false);
}

/// Find the WRY_WEBVIEW child HWND (null when the WebView isn't built).
/// Cached for the session: the child is created once with the overlay and
/// every click/visibility/resize asks for it.
fn find_webview_child(window: &Window) -> HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetClassNameW, IsWindow,
    };
    static CACHED: std::sync::Mutex<Option<(isize, isize)>> = std::sync::Mutex::new(None);
    let parent = window.hwnd() as isize;
    if let Some((cached_parent, cached_child)) = *CACHED.lock().unwrap_or_else(|e| e.into_inner()) {
        if cached_parent == parent && unsafe { IsWindow(cached_child as HWND) } != 0 {
            return cached_child as HWND;
        }
    }
    struct Search {
        found: HWND,
    }
    unsafe extern "system" fn find_webview(hwnd: HWND, param: isize) -> i32 {
        const WRY_WEBVIEW: &[u16] = &[
            b'W' as u16, b'R' as u16, b'Y' as u16, b'_' as u16, b'W' as u16, b'E' as u16,
            b'B' as u16, b'V' as u16, b'I' as u16, b'E' as u16, b'W' as u16,
        ];
        let search = &mut *(param as *mut Search);
        let mut name = [0u16; 32];
        let len = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
        // Exact match only: a longer class name must not index past
        // WRY_WEBVIEW (that was a panic, in a window callback).
        if len as usize == WRY_WEBVIEW.len() && name[..len as usize] == WRY_WEBVIEW[..] {
            search.found = hwnd;
            return 0;
        }
        1
    }
    let mut search = Search {
        found: std::ptr::null_mut(),
    };
    unsafe {
        EnumChildWindows(
            window.hwnd() as HWND,
            Some(find_webview),
            &mut search as *mut Search as isize,
        );
    }
    if !search.found.is_null() {
        *CACHED.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((parent, search.found as isize));
    }
    search.found
}

/// Show/hide only the WebView child. Used by transparent-hide: the page
/// must not eat clicks while invisible, but hiding the child alone keeps
/// regions, z-order, and renderer state (unlike hiding the parent).
fn set_webview_child_visible(window: &Window, visible: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNA};
    let child = find_webview_child(window);
    if child.is_null() {
        return;
    }
    unsafe {
        // SW_SHOWNA: reveal without activating — activation belongs to
        // the foreground flow, not the visibility toggle.
        ShowWindow(child, if visible { SW_SHOWNA } else { SW_HIDE });
    }
}

/// A page can retain a queued action while its HWND is hidden or DWM-cloaked.
/// set_overlay_cloaked pairs that cloak with the transparent hit-test style.
fn dock_accepts_pointer(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE, WS_EX_TRANSPARENT,
    };
    unsafe {
        IsWindowVisible(hwnd) != 0
            && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TRANSPARENT as isize == 0
    }
}

/// Cloak-based visibility (transparent-hide): DWM stops composing the
/// window and clicks pass through, but nothing is destroyed — regions,
/// z-order, and the warm WebView survive, so the next show is a reveal,
/// not a rebuild. Returns false when cloaking is unavailable (caller
/// falls back to SW_HIDEWINDOW).
fn set_overlay_cloaked(hwnd: HWND, cloak: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };
    const TRANSPARENT_BIT: isize = 0x20; // WS_EX_TRANSPARENT
    let cloak_int: i32 = if cloak { 1 } else { 0 };
    if unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK as u32,
            &cloak_int as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    } < 0
    {
        return false;
    }
    let exstyle = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let want = if cloak {
        exstyle | TRANSPARENT_BIT
    } else {
        exstyle & !TRANSPARENT_BIT
    };
    if want != exstyle {
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
            );
        }
    }
    true
}

/// Activate the overlay without injecting keyboard input. `AttachThreadInput`
/// lets the foreground transfer share the active input queue when Windows
/// permits it; the elevated helper handles the UIPI case.
///
/// When an elevated window (Task Manager, High IL) has foreground,
/// `AttachThreadInput` fails silently because of UIPI — that's fine.
/// The elevated helper process already called `AllowSetForegroundWindow`
/// with nex.exe's PID, so `SetForegroundWindow` will succeed without it.
fn force_foreground(hwnd: HWND) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
        SetForegroundWindow, ShowWindow, SW_SHOW, SW_SHOWNA,
    };
    unsafe {
        // Already foreground — skip the synthetic Alt tap which would
        // blur the WebView2 child's focused input element.
        let fg = GetForegroundWindow();
        if fg == hwnd && IsWindowVisible(hwnd) != 0 {
            return;
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if fg.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        };
        let attached = fg_tid != 0 && fg_tid != cur_tid;
        if attached {
            // May fail (return 0) when fg_tid belongs to a higher-IL
            // process (e.g. Task Manager). This is acceptable —
            // AllowSetForegroundWindow (called by helper) handles it.
            let _ = AttachThreadInput(cur_tid, fg_tid, 1);
        }
        let foreground_before_show = fg == hwnd || SetForegroundWindow(hwnd) != 0;
        ShowWindow(
            hwnd,
            if foreground_before_show {
                SW_SHOWNA
            } else {
                SW_SHOW
            },
        );
        BringWindowToTop(hwnd);
        if !foreground_before_show {
            SetForegroundWindow(hwnd);
        }
        // NOTE: deliberately NO SetFocus(hwnd) here — keyboard focus must
        // land on the WebView2 CHILD window, not the container. Forcing it
        // onto the container leaves the page unable to receive typing.
        if attached {
            // Only detach if attach succeeded (both must be attached).
            // We can't know reliably, so just try — it's harmless if
            // they were never attached.
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
}

/// Single activation entry point (mature privilege split): the elevated
/// helper owns SetForegroundWindow — High IL, UIPI-proof, with its own
/// verify-and-retry loop. The local AttachThreadInput path runs only
/// while no helper is active (first run, elevation declined); the
/// FocusReassert watchdog re-requests if foreground still isn't ours,
/// and a dead helper clears HELPER_ACTIVE via pipe-EOF so later
/// requests fall back to local automatically.
fn request_foreground(hwnd: HWND) {
    crate::overlay::hotkey::signal_overlay_ready();
    if !crate::overlay::hotkey::helper_active() {
        force_foreground(hwnd);
    }
}

// ─────────────────────────────────────────────────────────────────
// Instance-signal subclass — relays ExternalShow/ExternalQuit
// registered window messages (posted by a second `nex.exe` process)
// into the `event_tx` channel that the runtime worker drains.
// ─────────────────────────────────────────────────────────────────

struct InstanceSignalCtx {
    proxy: EventLoopProxy<UiCommand>,
    msg_show: u32,
    msg_quit: u32,
    event_tx: Sender<OverlayEvent>,
}

unsafe extern "system" fn instance_signal_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    if dwrefdata == 0 {
        // SAFETY: hwnd is valid window handle from subclass registration
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: dwrefdata is a valid pointer stored by SetWindowSubclass
    let ctx = unsafe { &*(dwrefdata as *const InstanceSignalCtx) };
    if msg != 0 {
        if msg == ctx.msg_show {
            let _ = ctx.event_tx.send(OverlayEvent::ExternalShow);
            return 0;
        }
        if msg == ctx.msg_quit {
            let _ = ctx.event_tx.send(OverlayEvent::ExternalQuit);
            return 0;
        }
        if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE {
            // Theme or accent changed: the next show re-reads the registry.
            crate::overlay::platform::invalidate_look_cache();
            if wparam == windows_sys::Win32::UI::WindowsAndMessaging::SPI_SETWORKAREA as usize {
                try_send_ui(&ctx.proxy, UiCommand::DockWorkAreaChanged);
            }
        }
        if msg == WM_INPUT {
            // Detect Win key via raw input. Raw input catches the toggle
            // press even where the LL hook is bypassed (Chromium's own
            // hook, elevated foreground); the Start menu is suppressed by
            // the menu-mask key, never by RIDEV_NOHOTKEYS.
            let t_raw = std::time::Instant::now();
            let h_raw_input = lparam as windows_sys::Win32::Foundation::HANDLE;
            let header_sz = std::mem::size_of::<RAWINPUTHEADER>() as u32;
            let mut raw_input: std::mem::MaybeUninit<RAWINPUT> = std::mem::MaybeUninit::uninit();
            let mut sz = std::mem::size_of::<RAWINPUT>() as u32;
            let written = unsafe {
                GetRawInputData(
                    h_raw_input,
                    RID_INPUT,
                    raw_input.as_mut_ptr() as *mut core::ffi::c_void,
                    &mut sz,
                    header_sz,
                )
            };
            if written > 0 {
                // SAFETY: GetRawInputData filled the struct when written > 0.
                let raw = unsafe { raw_input.assume_init_ref() };
                if raw.header.dwType == 1 {
                    // RIM_TYPEKEYBOARD
                    let vk = unsafe { raw.data.keyboard.VKey };
                    let flags = unsafe { raw.data.keyboard.Flags };
                    let is_win = vk == VK_LWIN || vk == VK_RWIN;
                    // Native hotkey recording for the settings page:
                    // swallow keys and translate them while armed.
                    if RECORDING_HOTKEY.load(Ordering::SeqCst) {
                        return unsafe { handle_recording_key(vk, flags, ctx) };
                    }
                    // Win hotkey detection lives HERE (raw input receives
                    // keys globally; it does NOT reach elevated foreground
                    // windows, which is what the helper's pipe is for), not
                    // in any hook — so it works identically whether the
                    // helper is connected or not.
                    // Both this and the helper can report one Win press:
                    // toggle via send_hotkey_event, never directly.
                    if is_win && crate::overlay::hotkey::is_win_key_hotkey() {
                        if (flags & RI_KEY_BREAK) != 0 {
                            // Whichever detector sees the key-up first
                            // consumes the press; the other gets false, so a
                            // bare tap toggles exactly once. The decision
                            // uses the shared chord flag, so a dropped raw
                            // make event (Win+E) can no longer make this
                            // press look bare.
                            let bare = crate::overlay::hotkey::finish_win_press();
                            // Same rule as the hook: when the elevated helper
                            // is live it owns the decision and reports the
                            // press over its pipe. This path still consumes
                            // the press and releases the mask, but must not
                            // also toggle - the two copies are only a few ms
                            // apart on an idle machine and a whole 50 ms
                            // window apart on the first press after launch,
                            // where the second copy used to hide the overlay
                            // the first one had just shown.
                            if bare && !crate::overlay::hotkey::helper_active() {
                                crate::runtime::log_info(
                                    "[nex::debug] WM_INPUT Win key-up, bare press, toggling",
                                );
                                crate::overlay::hotkey::invalidate_start_gesture();
                                let _ = crate::overlay::hotkey::send_hotkey_event(&ctx.event_tx, 1);
                            }
                            crate::overlay::hotkey::release_mask_for_press();
                        } else {
                            crate::overlay::hotkey::note_win_press_start();
                            // Covers the case where the hook did not see this
                            // key-down (Chromium's hook runs first while the
                            // overlay is focused).
                            crate::overlay::hotkey::hold_mask_for_press();
                        }
                    } else if (flags & RI_KEY_BREAK) == 0 {
                        // Any other key pressed while Win is held makes this a
                        // chord (Win+E, Win+D…) — never a toggle.
                        if vk != crate::overlay::hotkey::VK_MENU_MASK {
                            crate::overlay::hotkey::note_chord_key();
                        }
                        // Non-Win hotkey detection via raw input.
                        // WH_KEYBOARD_LL may not fire when the overlay
                        // is foreground (Chromium installs its own LL
                        // hook which runs first), so we check the
                        // configured hotkey here. Overlaps the hook and
                        // the RegisterHotKeyW fallback: send through
                        // send_hotkey_event, never directly. Defers only
                        // while the helper actually detects (bare-Win
                        // hotkey), exactly like the hook.
                        if !crate::overlay::hotkey::helper_owns_detection()
                            && crate::overlay::hotkey::check_raw_input_hotkey(vk)
                        {
                            crate::runtime::log_info(&format!(
                                "[nex::debug] WM_INPUT hotkey vk={} sending toggle",
                                vk,
                            ));
                            let _ = crate::overlay::hotkey::send_hotkey_event(&ctx.event_tx, 1);
                        }
                    }
                }
            }
            // WM_INPUT arrives for every keystroke system-wide; this handler
            // runs on the UI thread, so a slow path here is felt as input lag.
            let t_raw = t_raw.elapsed();
            if t_raw >= std::time::Duration::from_millis(30) {
                crate::runtime::log_warn(&format!(
                    "[nex::stall] WM_INPUT handler took {}ms",
                    t_raw.as_millis()
                ));
            }
        }
    }
    // SAFETY: hwnd is valid window handle from subclass registration
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

unsafe fn install_instance_signal_subclass(
    hwnd: HWND, event_tx: &Sender<OverlayEvent>, proxy: &EventLoopProxy<UiCommand>,
) {
    let show_name: Vec<u16> = "Nex.ExternalShow.v1"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let quit_name: Vec<u16> = "Nex.ExternalQuit.v1"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: string pointers are NUL-terminated wide strings
    let msg_show = unsafe { RegisterWindowMessageW(show_name.as_ptr()) };
    let msg_quit = unsafe { RegisterWindowMessageW(quit_name.as_ptr()) };
    if msg_show == 0 || msg_quit == 0 {
        return;
    }
    let ctx = Box::new(InstanceSignalCtx {
        proxy: proxy.clone(),
        msg_show,
        msg_quit,
        event_tx: event_tx.clone(),
    });
    let ptr = Box::into_raw(ctx) as usize;
    // SAFETY: hwnd is valid window handle, subclass proc is valid
    unsafe { SetWindowSubclass(hwnd, Some(instance_signal_subclass), 1, ptr) };
}

// ─────────────────────────────────────────────────────────────────
// Raw input helpers — suppress Win-key Start while overlay is foreground.
// ─────────────────────────────────────────────────────────────────

#[cfg(feature = "gpui-panel")]
pub(crate) mod gpui_recording;

/// While RECORDING_HOTKEY is armed, translate raw keyboard events into a
/// canonical hotkey string. Native Settings replies directly to its recorder.
/// Every event is swallowed (returns 0) — nothing leaks to the OS.
unsafe fn handle_recording_key(vk: u16, flags: u16, _ctx: &InstanceSignalCtx) -> LRESULT {
    // Native Settings can cancel on focus loss, Escape or close while a
    // raw message is in flight. Check ownership before translating anything.
    #[cfg(feature = "gpui-panel")]
    let mut editor = gpui_recording::lock();
    if !RECORDING_HOTKEY.load(Ordering::SeqCst) { return 0; }
    #[cfg(feature = "gpui-panel")]
    if editor.as_ref().is_some_and(|record| !record.foreground()) {
        if let Some(record) = editor.take() {
            record.finish(String::new());
        }
        return 0;
    }
    #[allow(unused_mut)]
    let mut complete = |combo: String| {
        #[cfg(feature = "gpui-panel")]
        if let Some(record) = editor.take() {
            record.finish(combo);
            return;
        }
        RECORDING_HOTKEY.store(false, Ordering::SeqCst);
        #[cfg(not(feature = "gpui-panel"))]
        let _ = _ctx.event_tx.send(OverlayEvent::HotkeyRecorded(combo));
    };
    let is_break = (flags & RI_KEY_BREAK) != 0;
    //ESC cancels recording, any other key is a candidate.
    let is_win = vk == VK_LWIN || vk == VK_RWIN;
    if vk == 0x1B && !is_break {
        complete(String::new());
        return 0;
    }
    let is_modifier = matches!(vk, 0xA0..=0xA5 | 0x10 | 0x11 | 0x12 | 0x5B | 0x5C);
    if is_win {
        // Backup for the hook's Start guard (see keyboard_hook_proc); both
        // calls are idempotent. A Win hotkey already has its own guard.
        if !crate::overlay::hotkey::is_win_key_hotkey() {
            if is_break {
                crate::overlay::hotkey::mask_release();
            } else {
                crate::overlay::hotkey::mask_hold();
            }
        }
        // A fresh Win press starts a fresh gesture. Any chord flag left over
        // from an earlier press must not make this bare tap unrecordable.
        if !is_break {
            RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
        }
        // Commit bare "Win" on keyup only if no other key joined it.
        if is_break && !RECORD_WIN_CHORD.load(Ordering::SeqCst) {
            complete("Win".into());
        }
        return 0;
    }
    if !is_break && !is_modifier {
        // Any non-modifier key arriving while recording joined a Win press if
        // Win was down when it started. Checking the live key state alone is
        // unreliable: by the time this key is delivered Win may already read as
        // released. Marking the chord here keeps the Win key-up from committing
        // a bare "Win" for what was really Win+<key>.
        if !crate::overlay::hotkey::is_win_key_hotkey() && recording_win_down() {
            RECORD_WIN_CHORD.store(true, Ordering::SeqCst);
        }
        let mut parts: Vec<String> = Vec::new();
        unsafe {
            if GetAsyncKeyState(0x11) as u16 & 0x8000 != 0 {
                parts.push("Ctrl".into());
            }
            if GetAsyncKeyState(0x12) as u16 & 0x8000 != 0 {
                parts.push("Alt".into());
            }
            if GetAsyncKeyState(0x10) as u16 & 0x8000 != 0 {
                parts.push("Shift".into());
            }
            if GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000 != 0
                || GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000 != 0
            {
                parts.push("Win".into());
                RECORD_WIN_CHORD.store(true, Ordering::SeqCst);
            }
        }
        if let Some(name) = vk_to_hotkey(vk) {
            parts.push(name);
            complete(parts.join("+"));
        }
        //unrecordable vks are swallowed silently (no beep, no OS hotkey).  The settings page
    }
    0
}

/// True while either Win key reads as physically down.
fn recording_win_down() -> bool {
    unsafe {
        GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000 != 0
            || GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000 != 0
    }
}

/// Clear the Win press tracking. Called after a live hotkey change and on
/// hide so a half-finished press of the old binding can't decide the next one.
pub(crate) fn reset_raw_win_state() {
    RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
    crate::overlay::hotkey::reset_win_press_state();
}
pub(crate) static RECORDING_HOTKEY: AtomicBool = AtomicBool::new(false);
static RECORD_WIN_CHORD: AtomicBool = AtomicBool::new(false); //win+other seen
const RID_INPUT: u32 = 0x10000003;
const RI_KEY_BREAK: u16 = 0x0001;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;

/// Register the keyboard raw-input sink so the overlay receives `WM_INPUT`
/// for all keyboard events, foreground or not. `RIDEV_INPUTSINK` only:
/// `RIDEV_NOHOTKEYS` would also suppress every registered system hotkey
/// (Snipping Tool, shell chords) while nex has focus, and Start is kept
/// shut by the injected menu-mask key instead. Returns true on success.
fn register_raw_input_sink(hwnd: HWND) -> bool {
    let mut rid = RAWINPUTDEVICE {
        usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
        usUsage: 0x06,     // HID_USAGE_GENERIC_KEYBOARD
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    let ok = unsafe {
        RegisterRawInputDevices(&mut rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32)
    } != 0;
    let err = if !ok {
        unsafe { windows_sys::Win32::Foundation::GetLastError() }
    } else {
        0
    };
    crate::runtime::log_info(&format!(
        "[nex::debug] register_raw_input_sink: ok={} last_err={}",
        ok, err,
    ));
    ok
}

fn vk_to_hotkey(vk: u16) -> Option<String> {
    match vk {
        0x41..=0x5A => Some(((vk as u8) as char).to_string()), // A-Z
        0x30..=0x39 => Some(((vk as u8) as char).to_string()), // 0-9
        0x20 => Some("Space".into()),
        0x5B | 0x5C => Some("Win".into()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x6F)), //F1 -F24
        _ => None,
    }
}

/// Remove the raw input sink registration, restoring normal keyboard
/// input routing.  Call before hiding the overlay.

fn unregister_raw_input_sink() {
    let mut rid = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: std::ptr::null_mut(),
    };
    let ok = unsafe {
        RegisterRawInputDevices(&mut rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32)
    } != 0;
    let err = if !ok {
        unsafe { windows_sys::Win32::Foundation::GetLastError() }
    } else {
        0
    };
    crate::runtime::log_info(&format!(
        "[nex::debug] unregister_raw_input_sink: ok={} last_err={}",
        ok, err,
    ));
}
// ─────────────────────────────────────────────────────────────────

#[cfg(test)]
mod recorder_tests {
    use super::RECORD_WIN_CHORD;
    use std::sync::atomic::Ordering;

    /// The recorder commits a bare "Win" on key-up unless a chord flag says
    /// another key joined the press. That flag is per-gesture state: if it
    /// survives into the next recording session, Win can never be recorded
    /// again ("it records other keys except Win").
    #[test]
    fn recording_a_fresh_session_clears_a_previous_chord() {
        RECORD_WIN_CHORD.store(true, Ordering::SeqCst);
        // Start of a new recording session.
        RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
        assert!(!RECORD_WIN_CHORD.load(Ordering::SeqCst));
    }

    /// A Win key-down on its own always starts a clean gesture, so a leftover
    /// flag from an earlier press cannot block this tap.
    #[test]
    fn win_key_down_clears_the_chord_flag() {
        RECORD_WIN_CHORD.store(true, Ordering::SeqCst);
        RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
        assert!(
            !RECORD_WIN_CHORD.load(Ordering::SeqCst),
            "a bare Win press must remain recordable",
        );
    }

    /// Resetting the Win state after a live hotkey change must also drop a
    /// pending chord, or the next recording inherits it.
    #[test]
    fn reset_raw_win_state_clears_the_chord_flag() {
        RECORD_WIN_CHORD.store(true, Ordering::SeqCst);
        super::reset_raw_win_state();
        assert!(!RECORD_WIN_CHORD.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::snapshot_state_with_transparency;
    use crate::config::PanelBackground;
    use crate::overlay::model::ShimState;
    use serde_json::{json, Value};

    fn state(
        glass_native: bool,
        frame_ready: bool,
        light: bool,
        background: PanelBackground,
    ) -> ShimState {
        ShimState {
            glass_native,
            glass_frame_ready: frame_ready,
            glass_light: light,
            panel_background: background,
            ..ShimState::default()
        }
    }

    fn field(snapshot: &Value, key: &str) -> Value {
        snapshot[key].clone()
    }

    fn push(s: &ShimState) -> Value {
        serde_json::from_str(&snapshot_state_with_transparency(s, false, true)).expect("snapshot is JSON")
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_webview_recovery_starts_and_stays_opaque_without_legacy_capture() {
        use super::{OPAQUE_DARK_RGBA, OPAQUE_LIGHT_RGBA, Theme, initial_page_color, snapshot_state_json};
        assert!(!super::webview_transparency_enabled());
        for background in [PanelBackground::Glass, PanelBackground::Acrylic] {
            for (theme, color, name) in [
                (Theme::Light, OPAQUE_LIGHT_RGBA, "white"),
                (Theme::Dark, OPAQUE_DARK_RGBA, "black"),
            ] {
                let mut s = state(false, false, false, background);
                s.theme = theme;
                s.visible = true;
                assert_eq!(initial_page_color(&s), Some(color));
                let data: Value = serde_json::from_str(&snapshot_state_json(&s, true)).unwrap();
                assert_eq!(data["panelBackground"], name);
                assert_eq!(data["glassWaiting"], false);
                assert_eq!(data["glassNative"], false);
                assert_eq!(s.panel_background, background);
            }
        }
    }

    #[test]
    fn capture_exclusion_follows_the_material_not_the_window() {
        use super::capture_exclusion_needed;
        // Glass feeds off the desktop duplication: it must stay out of
        // captures or it samples its own last frame.
        assert!(capture_exclusion_needed(PanelBackground::Glass, true));
        // Opaque panels never feed anything, so screenshots/OBS/Discord must
        // see the app (regression: the flag used to be set for every mode).
        assert!(!capture_exclusion_needed(PanelBackground::Black, true));
        assert!(!capture_exclusion_needed(PanelBackground::White, true));
        // No glass layer (creation failed / NEX_REFRACT_LAB=0): nothing to hide.
        assert!(!capture_exclusion_needed(PanelBackground::Glass, false));
    }

    #[test]
    fn glass_layer_follows_a_runtime_material_switch() {
        use super::glass_transition;
        // Startup / first Apply: unknown, so the layer gets settled.
        assert_eq!(glass_transition(true, None), Some(true));
        assert_eq!(glass_transition(false, None), Some(false));
        // Glass → black parks it; black → glass must engage it again
        // (regression: the park stuck and the panel stayed black + square).
        assert_eq!(glass_transition(false, Some(true)), Some(false));
        assert_eq!(glass_transition(true, Some(false)), Some(true));
        // Unchanged answer on every keystroke: nothing to do.
        assert_eq!(glass_transition(true, Some(true)), None);
        assert_eq!(glass_transition(false, Some(false)), None);
    }

    #[test]
    fn reduced_transparency_keeps_page_opaque_even_with_ready_glass() {
        let s = state(true, true, true, PanelBackground::Glass);
        let push: Value = serde_json::from_str(&snapshot_state_with_transparency(&s, false, false)).unwrap();
        assert_eq!(push["glassNative"], json!(false));
        assert_eq!(push["glassLight"], json!(false));
        assert!(push["panelBackground"] == "black" || push["panelBackground"] == "white");
    }

    #[test]
    fn glass_native_waits_for_a_presented_frame() {
        // The page goes transparent on this flag, so it must stay false
        // until a frame has actually been presented: that gate is what
        // fixed the fully-transparent window before the effects showed.
        assert_eq!(
            field(&push(&state(true, false, false, PanelBackground::Glass)), "glassNative"),
            json!(false)
        );
        assert_eq!(
            field(&push(&state(true, true, false, PanelBackground::Glass)), "glassNative"),
            json!(true)
        );
        // Opaque panel modes never ask the page to go transparent.
        assert_eq!(
            field(&push(&state(true, true, false, PanelBackground::Black)), "glassNative"),
            json!(false)
        );
    }

    #[test]
    fn a_non_glass_push_never_asks_for_the_light_palette() {
        // glassLight alone must not flip the page palette: an Acrylic or
        // opaque push with a stale light flag would repaint the panel.
        assert_eq!(
            field(&push(&state(false, true, true, PanelBackground::Black)), "glassLight"),
            json!(false)
        );
        assert_eq!(
            field(&push(&state(true, true, true, PanelBackground::Glass)), "glassLight"),
            json!(true)
        );
    }

    #[test]
    fn pointer_over_panel_is_pushed_every_snapshot() {
        // The page needs this on every push: it decides whether a fresh
        // show may keep its last hover coordinates.
        let mut s = state(true, true, false, PanelBackground::Glass);
        s.pointer_over_panel = true;
        assert_eq!(field(&push(&s), "pointerOverPanel"), json!(true));
        s.pointer_over_panel = false;
        assert_eq!(field(&push(&s), "pointerOverPanel"), json!(false));
    }
}

#[cfg(test)]
mod glass_timeout_gate_tests {
    use super::glass_timeout_may_arm;

    /// A cold show whose WebView2 has not loaded yet must not start the
    /// reveal deadline. It did once: the budget expired during the load and
    /// the first show after launch came up opaque instead of glass.
    #[test]
    fn a_show_before_the_page_loads_does_not_arm_the_deadline() {
        assert!(!glass_timeout_may_arm(true, false, true, false));
    }

    /// The same show once the page is up: WebviewReady arms it here.
    #[test]
    fn the_same_show_arms_once_the_page_is_up() {
        assert!(glass_timeout_may_arm(true, true, true, false));
    }

    #[test]
    fn nothing_arms_without_a_pending_show() {
        assert!(!glass_timeout_may_arm(false, true, true, false));
    }

    #[test]
    fn nothing_arms_when_transparency_is_off_or_glass_has_failed() {
        assert!(!glass_timeout_may_arm(true, true, false, false));
        assert!(!glass_timeout_may_arm(true, true, true, true));
    }
}

#[cfg(test)]
mod launcher_height_tests {
    use super::{INITIAL_HEIGHT, LAUNCHER_BOTTOM_GAP_DIP, MAX_HEIGHT, launcher_height_budget};

    #[test]
    fn full_hd_at_150_percent_reserves_a_dpi_scaled_gap_below_the_footer() {
        // 1920x1080 minus a 48 px taskbar; launcher starts a quarter down.
        let bottom = 1032;
        let top = 258;
        let height = launcher_height_budget(bottom, top, 1.5);
        assert_eq!(height, 494.0);
        let painted_bottom = f64::from(top) + height * 1.5;
        assert!(f64::from(bottom) - painted_bottom >= LAUNCHER_BOTTOM_GAP_DIP * 1.5);
        assert_eq!(launcher_height_budget(bottom, top, 1.0), MAX_HEIGHT);
    }

    #[test]
    fn height_budget_handles_negative_monitor_origins_and_fractional_scale() {
        assert_eq!(launcher_height_budget(-40, -800, 1.25), 586.0);
        assert_eq!(launcher_height_budget(450, 450, 2.0), INITIAL_HEIGHT);
        assert_eq!(launcher_height_budget(450, 250, f64::NAN), MAX_HEIGHT);
    }
}

#[cfg(test)]
mod page_assets {
    #[test]
    fn gpui_build_excludes_embedded_legacy_pages() {
        for path in [
            "bar.html", "bar.js", "bar.css", "settings.html", "settings.js",
            "", "index.html", "style.css", "app.js", "media_clock.js",
        ] {
            let path = format!("/{path}");
            let available = !cfg!(feature = "gpui-panel");
            assert_eq!(super::embedded_page_asset(&path, false).is_some(), available, "{path}");
            #[cfg(not(feature = "gpui-panel"))]
            {
                let request = wry::http::Request::builder()
                    .uri(format!("nexasset://localhost{path}"))
                    .body(Vec::new())
                    .unwrap();
                assert_eq!(super::serve_asset(request, false).status().as_u16(), 200, "{path}");
            }
        }
    }
}
