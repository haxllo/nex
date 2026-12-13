//! A bar along the top edge that the shell actually reserves.
//!
//! The panel is a floating `WS_POPUP` overlay: it appears where the cursor is and
//! a maximised window never knows it exists. A bar is the opposite contract. It
//! registers as an **AppBar** (`SHAppBarMessage`) so the shell reserves its edge,
//! and maximised windows stop below it instead of sliding under. That reservation
//! is the whole point — a bar that does not reserve is a floating window that
//! happens to sit at the top.
//!
//! GPUI builds own the top edge independently of the launcher. The shell
//! window is only a message target; the strip and controls have their own
//! input and rendering. A failed frame releases the edge, never a handoff.
//! A build without GPUI compiles the legacy page instead, never both.
//! Fullscreen detection uses the actual foreground window geometry.
//!
//! ## Licence note
//!
//! Seelen-UI's bar is the reference for how this should feel, and its
//! `libs/utils/src/windows/app_bar.rs` is the clearest place that sequence is
//! written down. It is AGPL-3.0 and this crate is MIT, so none of it is copied:
//! the calls below are written from the Win32 API and this crate's own shape.

#[cfg(not(feature = "gpui-panel"))]
mod legacy;
#[cfg(not(feature = "gpui-panel"))]
pub(crate) mod presentation;
#[cfg(not(feature = "gpui-panel"))]
use legacy::run;
#[cfg(feature = "gpui-panel")]
use native::run;
mod brightness;
mod brightness_io;
#[cfg(feature = "gpui-panel")]
pub(super) mod native;
mod refresh;
mod region;
pub(crate) mod reservation;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_BUSY,
    QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    IDC_ARROW, LoadCursorW, MSG, PM_REMOVE, PeekMessageW, PostQuitMessage, RegisterClassW, SW_HIDE,
    ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Height of the bar at 100% scale, in device-independent pixels.
///
/// Roughly the macOS menu bar at the same scale. Scaled by the monitor's DPI below,
/// so this is a floor rather than a count of device pixels.
pub const BAR_HEIGHT_DIP: i32 = 30;

/// Whether the strip is on screen, and when its loop last ran.
///
/// The taskbar gate may hide Explorer only while this says yes: a bar that is
/// off, failed to reserve its edge, or hung must not take the taskbar with it.
static BAR_SHOWN: AtomicBool = AtomicBool::new(false);
/// Legacy mode is enabled and has presented at least once. Stays true while the bar
/// is hidden for a fullscreen app, so the taskbar gate does not mistake that for
/// the bar being gone. Page-free mode never owns Explorer replacement and
/// advertises only a verified and currently visible GPUI frame.
static BAR_AVAILABLE: AtomicBool = AtomicBool::new(false);
static BAR_HEARTBEAT_MS: AtomicU64 = AtomicU64::new(0);

/// How stale the loop may be before the bar counts as gone.
///
/// The loop runs at worst once a second while the bar is hidden, and every
/// 120 ms while it is shown. Five seconds is far past both and short enough
/// that a hung strip gives the taskbar back before the user reaches for it.
const BAR_HEARTBEAT_STALE_MS: u64 = 5_000;

fn now_ms() -> u64 {
    // A system-clock change must not extend the lifetime of a stalled bar.
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    1 + START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Compatibility only: preserve the old shell opt-out when conflicting
/// preview flags are inherited. Never used to select the AppBar renderer.
pub(super) fn page_free_flag() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("NEX_GPUI_NATIVE_BAR").as_deref() == Ok("1"))
}

/// Whether the bar is on screen and its loop is answering.
///
/// Read by the runtime to decide whether the strip can carry the menu the
/// taskbar gate would hide. A hung bar answers false after five seconds, so
/// the gate restores the taskbar instead of leaving the user with neither.
pub fn is_shown() -> bool {
    BAR_SHOWN.load(Ordering::Acquire) && heartbeat_alive()
}

/// Legacy reports availability even while hidden for a fullscreen app.
/// Native reports only a currently verified visible frame. The legacy
/// taskbar gate follows this rather than [`is_shown`]: hiding the bar to get
/// out of a fullscreen app's way must not bring the Windows taskbar back over it.
pub fn is_available() -> bool {
    BAR_AVAILABLE.load(Ordering::Acquire) && heartbeat_alive()
}

fn heartbeat_alive() -> bool {
    let beat = BAR_HEARTBEAT_MS.load(Ordering::Acquire);
    beat != 0 && now_ms().saturating_sub(beat) < BAR_HEARTBEAT_STALE_MS
}

/// How often the fullscreen state is re-read.
///
/// The shell has no event for "a game went fullscreen" that a bar can rely on, so
/// this is polled. One second is short enough that the bar is gone before the
/// cursor reaches the top of the screen and long enough not to be a wakeup source —
/// the same order as the existing idle probe.
const FULLSCREEN_POLL_MS: u64 = 1000;

/// How often the strip is polled for the fullscreen pass while it is visible.
///
/// Shorter than the hidden interval because this is also how soon the pointer
/// landing on the strip is noticed, and the hover interval only starts then.
const VISIBLE_POLL_MS: u64 = 120;

/// How often the strip's status readings are refreshed.
///
/// A battery percentage and a network flag do not change faster than this, and a
/// push is a JSON encode plus a `PostWebMessageAsJson` - cheap, but not something
/// to do on every frame of a pointer that is merely hovering.
const STATUS_POLL: std::time::Duration = std::time::Duration::from_secs(10);

/// Where the bar sits, and what it looks like.
///
/// Sent to the worker so a setting change does not need a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarConfig {
    pub enabled: bool,
    /// Game mode, so the menu's row reads the same on the strip as in the tray.
    pub game_mode: bool,
    /// Whether the dock hides until the pointer reaches the bottom edge.
    pub dock_auto_hide: bool,
    /// The version an update check found, when one is waiting.
    ///
    /// `Some` draws the strip's update button; `None` removes it. The version is
    /// carried because "an update is available" without a number is a nag - the
    /// reader cannot tell whether it is worth interrupting what they are doing.
    pub update: Option<String>,
    /// This build's palette, so the bar matches the panel rather than guessing.
    pub background: crate::config::PanelBackground,
    pub theme: crate::overlay::model::Theme,
}

/// Height in device pixels for a monitor's DPI.
///
/// Rounded rather than truncated: truncating 125% of 30 to 37 loses a pixel at
/// every scale above 100%, which shows up as a bar a row short of its own frame.
pub fn bar_height_px(dpi: u32) -> i32 {
    let dpi = dpi.max(96) as i32;
    (BAR_HEIGHT_DIP * dpi + 48) / 96
}

/// The rectangle to ask the shell for, given the monitor being covered.
///
/// Full width of the monitor the bar is on, hanging from the top of that monitor
/// rather than the top of the primary one.
pub fn bar_rect(monitor: RECT, height: i32) -> RECT {
    RECT {
        left: monitor.left,
        top: monitor.top,
        right: monitor.right,
        bottom: monitor.top + height,
    }
}

/// Who owns the screen, as far as a bar cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenOwner {
    /// The shell says an app has the screen: a game, a fullscreen video, a
    /// presentation. The bar gets out of the way.
    AnApp,
    /// Nothing is claiming the screen, or the claim is our own window, or quiet
    /// hours are on.
    Nobody,
    /// The shell could not answer, or named a state this build does not know.
    /// Treated as `Nobody`: a bar that hides because a call failed is worse than
    /// one that stays.
    Unknown,
}

/// Read the shell's notification state and reduce it to who owns the screen.
pub fn classify(state: QUERY_USER_NOTIFICATION_STATE) -> ScreenOwner {
    if state == QUNS_RUNNING_D3D_FULL_SCREEN
        || state == QUNS_BUSY
        || state == QUNS_PRESENTATION_MODE
    {
        return ScreenOwner::AnApp;
    }
    if state == QUNS_ACCEPTS_NOTIFICATIONS
        || state == QUNS_APP
        || state == QUNS_QUIET_TIME
        || state == QUNS_NOT_PRESENT
    {
        return ScreenOwner::Nobody;
    }
    ScreenOwner::Unknown
}

/// Should the bar be on screen?
///
/// Enabled and not covered by a fullscreen app. Fullscreen is decided from the
/// foreground window's rect (`window_list::foreground_is_fullscreen`), not from
/// `SHQueryUserNotificationState`: that probe reports busy and presentation
/// states for reasons unrelated to the screen, which is why the first version
/// of this rule hid the bar with nothing taking the screen at all. A normal
/// maximised window is not fullscreen - it stops at the work area - so it does
/// not remove the bar.
pub fn bar_should_show(config: &BarConfig, fullscreen: bool) -> bool {
    config.enabled && !fullscreen
}

/// Background colour for the bar, in GDI's 0x00BBGGRR order.
///
/// The opaque panel modes win over the theme, exactly as they do for the panel: a
/// black panel is a choice, and a bar beside it that went light with the system
/// would read as two different apps.
///
/// Both builds use this decision; Glass and Acrylic use the solid system palette in GPUI.
pub fn bar_colour(config: &BarConfig) -> u32 {
    use crate::config::PanelBackground as B;
    use crate::overlay::model::Theme as T;
    match config.background {
        // The panel's own opaque tokens, not pure black and white: an opaque panel
        // paints --bg-opaque (#121212 graphite, #fafafa paper) and the bar has to
        // match it, or the two surfaces read as two different apps at the same
        // edge. These are the same numbers as OPAQUE_DARK_RGBA/OPAQUE_LIGHT_RGBA
        // in host.rs, which the native WebView surface is created with.
        B::Black => 0x0012_1212,
        B::White => 0x00fa_fafa,
        // Translucent choices always have a legible solid base.
        _ => match config.theme {
            T::Light => 0x00F3_F3F3,
            _ => 0x0020_2020,
        },
    }
}

/// Whether a surface reads as light, by Rec. 601 luma.
///
/// Rec. 601 rather than 709: the difference only matters on saturated colours, and
/// every surface here is a neutral. The threshold is the midpoint of the ramp, so
/// `#808080` counts as light - and gets dark text, which is the safe side of that
/// coin.
fn surface_is_light(colour: u32) -> bool {
    let r = (colour & 0xFF) as f32;
    let g = ((colour >> 8) & 0xFF) as f32;
    let b = ((colour >> 16) & 0xFF) as f32;
    (0.299 * r + 0.587 * g + 0.114 * b) >= 128.0
}

/// Spawn the bar and return the channel that changes it.
///
/// Started even when the setting is off at launch, and idle until it is turned on:
/// one owner of the window's lifetime is easier to be sure of than a thread that is
/// started later from somewhere else.
pub fn spawn(
    config: BarConfig,
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
) -> (Sender<BarConfig>, Option<std::thread::JoinHandle<()>>) {
    let (tx, rx) = channel::<BarConfig>();
    let join = std::thread::Builder::new()
        .name("nex-bar".into())
        .spawn(move || run(config, rx, actions))
        .ok();
    (tx, join)
}

/// Give the owner time to release its AppBar, without making a hung
/// WebView or Win32 call block the application's shutdown indefinitely.
pub fn finish_shutdown(join: Option<std::thread::JoinHandle<()>>) {
    if let Some(join) = join {
        let deadline = Instant::now() + Duration::from_millis(1250);
        while !join.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }
        if join.is_finished() {
            let _ = join.join();
        } else {
            crate::logging::warn("[nex][bar] stopped waiting for AppBar shutdown");
        }
    }
}

/// Sleep for `total`, pumping the thread's message queue as it goes.
///
/// Service shell callbacks and renderer wakes even during the idle interval.
fn wait_pumping(total: std::time::Duration) {
    use windows::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjects, QS_ALLINPUT};

    let deadline = std::time::Instant::now() + total;
    loop {
        pump_messages();
        #[cfg(feature = "gpui-panel")]
        if native::take_wake() {
            break;
        }
        if reservation::callback_pending() {
            break;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let ms = left.as_millis().min(u32::MAX as u128) as u32;
        // No handles: block until this thread has a message or the time is up.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
        }
    }
}

/// The window belongs to this thread, so these messages arrive here and nowhere
/// else; not pumping them means the shell's own messages (position changes, the
/// AppBar callback) are never delivered.
fn pump_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Worker-owned bar window.
struct BarWindow {
    hwnd: HWND,
    #[cfg(feature = "gpui-panel")]
    strip: native::Controller,
    #[cfg(feature = "gpui-panel")]
    native_live: bool,
    #[cfg(not(feature = "gpui-panel"))]
    page: legacy::Page,
    machine: crate::status::Status,
    brightness: brightness::Worker,
    #[cfg(feature = "gpui-panel")]
    machine_revision: u64,
    refresh: refresh::Refresh,
    /// Owns this HWND's shell reservation independently of the page.
    edge: reservation::AppBarReservation,
    /// The runtime's event channel: what a bar action becomes.
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
}

impl BarWindow {
    /// A message target and reservation owner only. No renderer or shell
    /// registration is created here. Both modes use this same ownership path.
    fn create_owner(
        actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
    ) -> Result<Self, String> {
        use windows::Win32::Foundation::HINSTANCE;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::core::PCWSTR;

        let instance: HINSTANCE =
            unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e:?}"))? }
                .into();

        let class_name: Vec<u16> = "NexBar".encode_utf16().chain(std::iter::once(0)).collect();
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_proc),
            hInstance: instance,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            // No class brush: the shell owner never paints over the renderer.
            hbrBackground: Default::default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // A second registration for the same class is a no-op, so a bar that was
        // released and shown again does not have to know whether it got here first.
        unsafe { RegisterClassW(&class) };

        // Never activate the owner or put it in Alt+Tab. The GPUI owner
        // installs an empty input region before it is shown.
        let ex = WINDOW_EX_STYLE(WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0);
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WINDOW_STYLE(WS_POPUP.0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
            .map_err(|e| format!("CreateWindowExW(NexBar) failed: {e:?}"))?
        };

        Ok(Self {
            hwnd,
            edge: reservation::AppBarReservation::new(hwnd),
            #[cfg(feature = "gpui-panel")]
            strip: Default::default(),
            #[cfg(feature = "gpui-panel")]
            native_live: false,
            #[cfg(not(feature = "gpui-panel"))]
            page: Default::default(),
            machine: crate::status::read_with_brightness(None, 0),
            brightness: brightness::Worker::new(),
            #[cfg(feature = "gpui-panel")]
            machine_revision: 0,
            refresh: refresh::Refresh::seeded(Instant::now()),
            actions,
        })
    }

    /// Hide and hand the reserved space back.
    ///
    /// Unregistering is the part that matters: a hidden bar that keeps its strip
    /// leaves a fullscreen app with a top edge it cannot draw on.
    fn release(&mut self) {
        self.brightness.update(self.hwnd.0 as _, false, false);
        #[cfg(feature = "gpui-panel")]
        self.stop_strip();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.edge.release();
    }
}

static DISPLAY_DIRTY: AtomicBool = AtomicBool::new(false);

static PROBE_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
impl Drop for BarWindow {
    fn drop(&mut self) {
        self.release();
        BAR_SHOWN.store(false, Ordering::Relaxed);
        BAR_AVAILABLE.store(false, Ordering::Relaxed);
        #[cfg(not(feature = "gpui-panel"))]
        self.page.close();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn probe_once(tag: &str) {
    if let Ok(mut g) = PROBE_AT.lock() {
        let now = std::time::Instant::now();
        if g.map_or(true, |t| now.duration_since(t).as_millis() > 500) {
            *g = Some(now);
            crate::logging::info(&format!("[nex][bar] hover hits {tag}"));
        }
    }
}

/// Do what the user asked the strip to do.
///
/// One place, so the protocol path and anything later cannot disagree: a bar
/// action becomes the same `OverlayEvent` the tray and the hotkey send.
fn dispatch_bar_action(
    actions: &crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
    action: crate::overlay::ipc::BarAction,
) {
    use crate::overlay::ipc::BarAction;
    match action {
        BarAction::Settings => {
            crate::logging::info("[nex][bar] action settings");
            let _ = actions.send(crate::overlay::model::OverlayEvent::OpenSettings);
        }
        BarAction::Search => {
            // The same event a hotkey press sends: one toggle path, so the bar
            // cannot open the panel in a state the keyboard would not.
            crate::logging::info("[nex][bar] action search");
            let _ = actions.send(crate::overlay::model::OverlayEvent::hotkey(0));
        }
        BarAction::DockAutoHide(on) => {
            crate::logging::info(&format!("[nex][bar] dock auto-hide -> {on}"));
            let _ = actions.send(crate::overlay::model::OverlayEvent::SetDockAutoHide(on));
        }
        BarAction::SystemSound => open_system_settings("ms-settings:sound", "sound"),
        BarAction::SystemNetwork => open_system_settings("ms-settings:network", "network"),
        BarAction::Launch(path) => {
            // The same event the panel's Quick Launch sends, so a pin runs the same
            // code whether it was clicked on the strip or in the overlay.
            crate::logging::info("[nex][bar] action launch");
            let _ = actions.send(crate::overlay::model::OverlayEvent::LaunchQuickLaunch(path));
        }
        BarAction::Menu(id) => {
            match crate::overlay::tray::menu_event(&id) {
                Some(event) => {
                    crate::logging::info(&format!("[nex][bar] action menu {id}"));
                    let _ = actions.send(event());
                }
                // A row the table does not carry is refused here rather than
                // guessed at: the page can only name a row, never invent one.
                None => crate::logging::warn("[nex][bar] unknown menu row"),
            }
        }
        // Applied by `drain_page_command`, which owns the config a repaint needs;
        // reaching this from anywhere else means a second path lost the volume.
        BarAction::Volume(_)
        | BarAction::Mute(_)
        | BarAction::MicVolume(_)
        | BarAction::MicMute(_)
        | BarAction::SetDevice(_)
        | BarAction::DismissNotification(_)
        | BarAction::ClearNotifications
        | BarAction::Radio { .. }
        | BarAction::AppVolume { .. }
        | BarAction::Brightness(_)
        | BarAction::Dnd(_) => {
            crate::logging::warn("[nex][bar] volume action reached the event path");
        }
        BarAction::Unknown(_) => {
            crate::logging::warn("[nex][bar] unknown action");
        }
    }
}

/// Open one Windows settings page, off the bar thread.
///
/// ShellExecute returns quickly, but the settings app is another process and
/// the strip must keep answering clicks.
fn open_system_settings(uri: &'static str, what: &'static str) {
    crate::logging::info(&format!("[nex][bar] action Windows {what} settings"));
    std::thread::spawn(move || {
        if let Err(error) = crate::action_executor::launch_open_target(uri) {
            crate::logging::warn(&format!("[nex][bar] {what} settings: {error:?}"));
        }
    });
}

unsafe extern "system" fn bar_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        HTCLIENT, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, SetCursor, WM_MOUSEACTIVATE, WM_NCHITTEST,
        WM_SETCURSOR,
    };
    unsafe {
        match msg {
            reservation::CALLBACK_MESSAGE => {
                reservation::notify(hwnd, wparam.0);
                LRESULT(0)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_DISPLAYCHANGE
            | windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
                // Reposition the existing reservation on its owning loop, not
                // recursively inside SetWindowPos. An old GPUI generation can
                // never be presented against a newly measured edge.
                DISPLAY_DIRTY.store(true, Ordering::Release);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            // The bar owns the strip and must eat the click there: a click that
            // fell through to the desktop or the app deactivated it - the dark
            // frame - and the hover came back as the busy glyph. `HTCLIENT`
            // consumes it over the strip; `MA_NOACTIVATE` makes sure swallowing
            // it cannot activate this window either.
            WM_NCHITTEST => {
                probe_once("NexBar");
                LRESULT(HTCLIENT as isize)
            }
            WM_MOUSEACTIVATE => {
                #[cfg(not(feature = "gpui-panel"))]
                crate::logging::info("[nex][bar] page got WM_MOUSEACTIVATE");
                LRESULT(MA_NOACTIVATE as isize)
            }
            #[cfg(not(feature = "gpui-panel"))]
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
                crate::logging::info("[nex][bar] page got WM_LBUTTONDOWN - hit-test not passing");
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            #[cfg(not(feature = "gpui-panel"))]
            windows::Win32::UI::WindowsAndMessaging::WM_ACTIVATE => {
                crate::logging::info("[nex][bar] page got WM_ACTIVATE");
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SETCURSOR => {
                if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                    let _ = SetCursor(Some(arrow));
                }
                LRESULT(1)
            }
            // Never erase: a click that repaints the backing store is the black
            // frame, and this window draws nothing of its own.
            windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BAR_HEIGHT_DIP, BarConfig, ScreenOwner, bar_colour, bar_height_px, bar_rect,
        bar_should_show, classify,
    };
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::Shell::{
        QUERY_USER_NOTIFICATION_STATE, QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_BUSY,
        QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
    };

    fn cfg(enabled: bool) -> BarConfig {
        BarConfig {
            enabled,
            game_mode: false,
            dock_auto_hide: false,
            update: None,
            background: crate::config::PanelBackground::Glass,
            theme: crate::overlay::model::Theme::Dark,
        }
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_disabled_appbar_quits_without_starting_a_renderer_or_taking_an_edge() {
        let (actions, events) = crossbeam_channel::unbounded();
        let (config, join) = super::spawn(cfg(false), actions);
        drop(config);
        let join = join.expect("bar owner thread");
        super::finish_shutdown(Some(join));
        assert!(matches!(
            events.try_recv(),
            Err(crossbeam_channel::TryRecvError::Disconnected)
        ));
        assert!(!super::is_available() && !super::is_shown());
    }

    #[test]
    fn the_setting_and_a_fullscreen_app_decide_the_bar() {
        // A normal desktop keeps it; a fullscreen app takes the edge back, as
        // macOS does with its menu bar. A maximised window is not fullscreen - it
        // stops at the work area - so the caller's rect test says false for it.
        assert!(bar_should_show(&cfg(true), false));
        assert!(
            !bar_should_show(&cfg(true), true),
            "fullscreen must hand the reserved edge back"
        );
        assert!(!bar_should_show(&cfg(false), false));
        assert!(!bar_should_show(&cfg(false), true));
    }

    #[test]
    fn the_shell_probe_still_classifies_what_it_sees() {
        // The probe no longer decides anything, but it is still read for the log line
        // that records who owns the screen - and its mapping should not drift into
        // nonsense while nothing asserts on it.
        assert_eq!(classify(QUNS_RUNNING_D3D_FULL_SCREEN), ScreenOwner::AnApp);
        assert_eq!(classify(QUNS_BUSY), ScreenOwner::AnApp);
        assert_eq!(classify(QUNS_APP), ScreenOwner::Nobody);
        assert_eq!(classify(QUNS_QUIET_TIME), ScreenOwner::Nobody);
        assert_eq!(
            classify(QUERY_USER_NOTIFICATION_STATE(99)),
            ScreenOwner::Unknown
        );
    }

    #[test]
    fn the_bar_hangs_from_its_own_monitor_not_the_primary() {
        // A bar on the second display belongs on that display's top edge. Asking
        // for the primary's origin is how a bar ends up on the wrong screen.
        let second = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let rect = bar_rect(second, 30);
        assert_eq!((rect.left, rect.right), (1920, 3840));
        assert_eq!((rect.top, rect.bottom), (0, 30));

        // A monitor left of the primary has a negative origin; that is a valid
        // place for a bar and must not be clamped to zero.
        let left = RECT {
            left: -1280,
            top: 0,
            right: 0,
            bottom: 1024,
        };
        let rect = bar_rect(left, 30);
        assert_eq!((rect.left, rect.right), (-1280, 0));
    }

    #[test]
    fn the_bar_height_scales_without_losing_a_pixel() {
        assert_eq!(bar_height_px(96), BAR_HEIGHT_DIP);
        // Truncating 125% of 30 gives 37 and a bar a row short of its own frame.
        assert_eq!(bar_height_px(120), 38);
        assert_eq!(bar_height_px(144), 45);
        assert_eq!(bar_height_px(192), 60);
        // A monitor that answers nothing still gets a usable bar.
        assert_eq!(bar_height_px(0), BAR_HEIGHT_DIP);
    }

    #[test]
    fn the_opaque_panel_modes_win_over_the_theme() {
        // A bar beside a black panel must be black. Following the system theme
        // there would read as two different apps.
        use crate::config::PanelBackground as B;
        use crate::overlay::model::Theme as T;
        let black = BarConfig {
            enabled: true,
            game_mode: false,
            dock_auto_hide: false,
            update: None,
            background: B::Black,
            theme: T::Light,
        };
        let white = BarConfig {
            enabled: true,
            game_mode: false,
            dock_auto_hide: false,
            update: None,
            background: B::White,
            theme: T::Dark,
        };
        // The panel's --bg-opaque, not pure black/white: the native surface the
        // page is created with is 0x121212 / 0xfafafa, and a bar that went pure
        // black beside it would show the seam.
        assert_eq!(bar_colour(&black), 0x0012_1212);
        assert_eq!(bar_colour(&white), 0x00fa_fafa);
        // Glass and Acrylic follow the system theme.
        let glass_light = BarConfig {
            theme: T::Light,
            ..cfg(true)
        };
        assert_ne!(bar_colour(&glass_light), bar_colour(&cfg(true)));
    }
}
