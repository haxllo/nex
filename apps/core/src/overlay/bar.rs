//! A bar along the top edge that the shell actually reserves.
//!
//! The panel is a floating `WS_POPUP` overlay: it appears where the cursor is and
//! a maximised window never knows it exists. A bar is the opposite contract. It
//! registers as an **AppBar** (`SHAppBarMessage`) so the shell reserves its edge,
//! and maximised windows stop below it instead of sliding under. That reservation
//! is the whole point — a bar that does not reserve is a floating window that
//! happens to sit at the top.
//!
//! ## What this is, and what it is not yet
//!
//! Phase 1 was the window contract: reserve the top edge, follow the theme, gate on
//! `[bar] enabled`, and get out of the way for fullscreen apps.
//!
//! Phase 2 removes the GDI scaffolding phase 1 proved the reserve with. There is no
//! `WM_PAINT` or `WM_ERASEBKGND` handling, no class brush and no colour stored on the
//! window, so the strip is transparent until the bar's own WebView2 page paints it —
//! the same contract as the panel (`docs/development/overlay-and-glass.md`: rendering
//! is HTML in a WebView). The window owns the edge; the page owns the pixels.
//!
//! ## Fullscreen
//!
//! A bar that keeps its reserved strip while a game runs fullscreen either pushes
//! the game down or fights it for the top of the screen. `SHQueryUserNotificationState`
//! is the shell's own answer to "is something taking the screen right now", so it
//! decides rather than a guess from window sizes. While an app owns the screen the
//! bar unregisters as well as hiding: unregistering is what hands the reserved
//! space back, so a fullscreen app gets the whole display rather than a strip it
//! cannot draw on.
//!
//! ## Licence note
//!
//! Seelen-UI's bar is the reference for how this should feel, and its
//! `libs/utils/src/windows/app_bar.rs` is the clearest place that sequence is
//! written down. It is AGPL-3.0 and this crate is MIT, so none of it is copied:
//! the calls below are written from the Win32 API and this crate's own shape.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};

use wry::{WebView, WebViewBuilder, WebViewExtWindows, WebViewBuilderExtWindows};

use super::host::{DISABLE_NATIVE_CONTEXT_MENU, WEBVIEW_BROWSER_ARGS};
use super::refraction::PanelMaterial;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Shell::{
    APPBARDATA, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, QUNS_ACCEPTS_NOTIFICATIONS,
    QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME,
    QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE, SHAppBarMessage,
};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, RGN_OR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, DispatchMessageW, GetSystemMetrics, LoadCursorW, PeekMessageW,
    PostQuitMessage, RegisterClassW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MSG, PM_REMOVE, SM_CXSCREEN, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Height of the bar at 100% scale, in device-independent pixels.
///
/// Roughly the macOS menu bar at the same scale. Scaled by the monitor's DPI below,
/// so this is a floor rather than a count of device pixels.
pub const BAR_HEIGHT_DIP: i32 = 30;

/// Room below the strip for the popups, in device-independent pixels.
///
/// The window is taller than the space the shell reserves, and the region decides
/// what is clickable: a 30 px window clips its own children, so a popup drawn
/// inside it was cut off at the strip's bottom edge. The AppBar reservation still
/// asks for the strip alone - the taller window is ours, not the shell's - and the
/// region is trimmed back to the strip the moment the menu closes, so an app's
/// title bar underneath cannot lose a click to invisible window space.
///
/// 420 rather than the old 300: the Control Center with its toggles, brightness,
/// focus row, adapter list, device list and footer came to more than 300 and was
/// clipped by the window. The extra room is transparent and outside the region
/// when nothing is open, so it costs no clicks and no pixels.
pub const BAR_MENU_AREA_DIP: i32 = 420;

/// Whether the strip is on screen, and when its loop last ran.
///
/// The taskbar gate may hide Explorer only while this says yes: a bar that is
/// off, failed to reserve its edge, or hung must not take the taskbar with it.
static BAR_SHOWN: AtomicBool = AtomicBool::new(false);
/// The bar is enabled and has presented at least once. Stays true while the bar
/// is hidden for a fullscreen app, so the taskbar gate does not mistake that for
/// the bar being gone.
static BAR_AVAILABLE: AtomicBool = AtomicBool::new(false);
static BAR_HEARTBEAT_MS: AtomicU64 = AtomicU64::new(0);

/// How stale the loop may be before the bar counts as gone.
///
/// The loop runs at worst once a second while the bar is hidden, and every
/// 120 ms while it is shown. Five seconds is far past both and short enough
/// that a hung strip gives the taskbar back before the user reaches for it.
const BAR_HEARTBEAT_STALE_MS: u64 = 5_000;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether the bar is on screen and its loop is answering.
///
/// Read by the runtime to decide whether the strip can carry the menu the
/// taskbar gate would hide. A hung bar answers false after five seconds, so
/// the gate restores the taskbar instead of leaving the user with neither.
pub fn is_shown() -> bool {
    BAR_SHOWN.load(Ordering::Relaxed) && heartbeat_alive()
}

/// Whether the bar is enabled and its loop is answering, even while hidden for
/// a fullscreen app.
///
/// The taskbar gate follows this rather than [`is_shown`]: hiding the bar to get
/// out of a fullscreen app's way must not bring the Windows taskbar back over it.
pub fn is_available() -> bool {
    BAR_AVAILABLE.load(Ordering::Relaxed) && heartbeat_alive()
}

fn heartbeat_alive() -> bool {
    let beat = BAR_HEARTBEAT_MS.load(Ordering::Relaxed);
    beat != 0 && now_ms().saturating_sub(beat) < BAR_HEARTBEAT_STALE_MS
}

/// How often the fullscreen state is re-read.
///
/// The shell has no event for "a game went fullscreen" that a bar can rely on, so
/// this is polled. One second is short enough that the bar is gone before the
/// cursor reaches the top of the screen and long enough not to be a wakeup source —
/// the same order as the existing idle probe.
const FULLSCREEN_POLL_MS: u64 = 1000;

/// How often a command is read while the pointer is on the strip.
///
/// A click is answered by reading a value back out of the page, and that read used
/// to happen once per second - so the bar answered a click up to a second late
/// while the hotkey, which sends an event, answered at once. The pointer being on
/// the strip is the only thing a command can come from, so that is when the read
/// runs: 50 ms, three frames, which is under the eye's notice, and not a
/// wake-up per second when nobody is near it. It used to be 16 ms, one
/// `evaluate_script` per frame with no wait for the last one to answer - a
/// queue of script calls is not a faster click, it is a busier strip.
const HOVER_POLL_MS: u64 = 50;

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
    if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_BUSY || state == QUNS_PRESENTATION_MODE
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
/// This module no longer paints with it: [`bar_theme`] carries the result to the
/// page as `--bar-surface`. It stays the one place the decision is made, so the
/// palette rule is tested here rather than re-derived in JavaScript.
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
        // Glass and Acrylic have no page behind them here yet, so they take the
        // theme's own surface rather than pretending to be something they are not.
        _ => match config.theme {
            T::Light => 0x00F3_F3F3,
            _ => 0x0020_2020,
        },
    }
}

/// The material the strip's pane draws for a panel background.
///
/// One mapping, used by both the bar thread (to tell the worker) and the page
/// (as `data-bar-material`), so the two cannot disagree about what "black" means.
pub fn bar_panel_material(background: crate::config::PanelBackground) -> PanelMaterial {
    use crate::config::PanelBackground as B;
    match background {
        B::Glass => PanelMaterial::Lens,
        B::Acrylic => PanelMaterial::Acrylic,
        B::Black | B::White => PanelMaterial::Opaque,
    }
}

/// The strip's palette, as the page needs it.
///
/// The page does not re-derive any of this: it paints what it is given. Two
/// decisions live here instead, next to the panel's, because they are the same
/// decisions and a second implementation in JavaScript would drift.
///
/// * `panel_background` wins over light/dark. An opaque black panel sends
///   `theme: "light"` with a `#121212` surface: the theme attribute is still
///   there for the radii, the focus ring and the motion, but the strip is black.
/// * The foreground follows the *surface*, not the theme, for the same reason.
///   White opaque mode under a dark theme is a white strip with dark text, or the
///   text is illegible on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarTheme {
    /// `glass`, `acrylic` or `opaque` - what `bar.css` hangs its rim on.
    pub material: &'static str,
    /// `dark` or `light` - the token set around the strip.
    pub theme: &'static str,
    /// CSS colour for `--bar-surface`.
    pub surface: String,
    /// CSS colour for `--bar-foreground`, chosen against `surface`.
    pub foreground: String,
    /// CSS colour for `--bar-border`.
    pub border: String,
    /// `--bar-height`, in device-independent pixels.
    pub height: i32,
}

/// sRGB hex from GDI's `0x00BBGGRR` order. GDI orders BGR, CSS orders RGB, so a
/// straight format of the number would paint black as blue.
fn css_hex(colour: u32) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        colour & 0xFF,
        (colour >> 8) & 0xFF,
        (colour >> 16) & 0xFF
    )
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

pub fn bar_theme(config: &BarConfig) -> BarTheme {
    use crate::config::PanelBackground as B;
    use crate::overlay::model::Theme as T;

    let colour = bar_colour(config);
    let light = surface_is_light(colour);
    let material = match config.background {
        B::Glass => "glass",
        B::Acrylic => "acrylic",
        B::Black | B::White => "opaque",
    };
    BarTheme {
        material,
        theme: match config.theme {
            T::Light => "light",
            _ => "dark",
        },
        surface: css_hex(colour),
        // The panel's own text tokens: --text on dark, --text on light.
        foreground: if light { "#373737" } else { "#c8c8c8" }.to_string(),
        // The panel's --border on light, --panel-edge on dark.
        border: if light {
            "rgba(0, 0, 0, 0.09)"
        } else {
            "rgba(255, 255, 255, 0.1)"
        }
        .to_string(),
        height: BAR_HEIGHT_DIP,
    }
}

/// Whether the strip has native glass behind it right now.
///
/// The pane is built by the glass worker after this thread's window exists, so the
/// live flag is read per poll rather than latched at creation. An opaque panel mode
/// wins over the lens exactly as it does for the page's surface: a black bar beside
/// a black panel is a choice, and a bar that went transparent under it would show
/// the desktop through a surface the user asked to be solid.
fn bar_native(config: &BarConfig, live: bool) -> bool {
    let _ = config;
    // Every look is the pane now - lens, acrylic, and a solid fill for the opaque
    // modes - so "native" is exactly "the pane presented". It used to be gated on
    // `!opaque` because the page painted those, and the page's WebView2 child is
    // hidden by the browser whenever it likes: dark and light came back a
    // transparent hole. The page is only the fallback for a lost pane, which is
    // exactly what `live == false` means.
    live
}

/// The live reading of [`bar_native`].
fn glass_native(config: &BarConfig) -> bool {
    bar_native(config, crate::overlay::refraction::bar_glass_live())
}

/// The page window's extended style.
///
/// `WS_EX_NOREDIRECTIONBITMAP` is the CIQ-351 half of it: the page window has
/// no GDI redirection surface, only its WebView2 child's composition - the
/// same kind of window as the launcher's (`host.rs`, `with_no_redirection_bitmap`)
/// and the glass panes, the windows whose capture exclusion has never blacked
/// anything. f317bcee excluded a *redirected* page window and the strip went
/// black. The rest is the bar's contract: never take focus, stay out of
/// Alt+Tab, stay on top. Not `WS_EX_LAYERED` and not `WS_EX_TRANSPARENT`: the
/// page owns its clicks.
fn bar_ex_style() -> WINDOW_EX_STYLE {
    WINDOW_EX_STYLE(
        WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_NOREDIRECTIONBITMAP.0,
    )
}

/// Whether the page must be out of the desktop capture (CIQ-351).
///
/// The pane's lens and frost read the one desktop duplication, and the page
/// draws the strip's icons, text and clock right over it: in the capture, they
/// are the backdrop the pane bends - the copy of the strip's contents in its own
/// glass. The launcher never had it because its window is excluded while glass
/// is live (`host::capture_exclusion_needed`); this is the strip's version of
/// that rule:
///
/// - only while the pane is live and samples the desktop - an `Opaque` look reads
///   nothing, and a lost pane leaves the page as the strip's only paint - so in
///   both cases screenshots, OBS and screen sharing still see the bar;
/// - never under `NEX_BAR_CAPTURE_VISIBLE=1`, which keeps the page readable by a
///   screenshot for verification runs (the excluded strip shows only the pane);
/// - never again once the worker saw the exclusion black the strip
///   (`refraction::BlackoutGuard`).
fn bar_capture_exclusion_needed(
    material: PanelMaterial,
    live: bool,
    keep_visible: bool,
    blacked_out: bool,
) -> bool {
    live && material != PanelMaterial::Opaque && !keep_visible && !blacked_out
}

/// `NEX_BAR_CAPTURE_VISIBLE` read once: it is a launch switch, not a setting.
fn capture_kept_visible() -> bool {
    static KEEP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KEEP.get_or_init(|| std::env::var_os("NEX_BAR_CAPTURE_VISIBLE").is_some())
}

/// The strip's palette as the page reads it - the `v` of a `barState` message.
///
/// The page does not decide any of this: the material, the surface from
/// [`bar_colour`], and a foreground and border chosen against the surface. Keeping
/// it here means the bar and the panel cannot disagree about what "black" or
/// "light" means, and the contrast rule has one implementation, tested in this
/// module, rather than a second one in JavaScript that drifts from it.
///
/// `native` is the one fact the page cannot derive: whether the worker's pane is
/// behind it. True means drop `--bar-surface`; false means paint it, so a lost
/// device leaves a legible strip rather than a hole.
fn bar_state_value(
    config: &BarConfig,
    native: bool,
    machine: &crate::status::Status,
) -> serde_json::Value {
    let theme = bar_theme(config);
    serde_json::json!({
        "theme": theme.theme,
        "material": theme.material,
        "surface": theme.surface,
        "foreground": theme.foreground,
        "border": theme.border,
        "height": theme.height,
        // How far the popups may hang below the strip before the window clips
        // them. Sent rather than duplicated in bar.css: the window size and the
        // panel's max-height must be the same number.
        "menuRoom": BAR_MENU_AREA_DIP,
        "native": native,
        // The backdrop's own palette, scored over the strip's rect. `theme` and
        // `foreground` above are the surface *token*, which is the right answer
        // only when the page is what paints the strip - for glass and acrylic the
        // text sits on refracted wallpaper and these decide what it can be read
        // against. Sent only while the pane is live; a parked pane leaves the
        // token to speak for itself.
        "glassLight": native && crate::overlay::refraction::bar_glass_light(),
        "glassInk": if native { crate::overlay::refraction::bar_glass_ink() } else { 0 },
        // The machine's own state: battery, network, Bluetooth. Read on the frame
        // that pushes it rather than remembered, so unplugging the mains shows up
        // on the next push instead of whenever a cache expired. The reading is
        // taken once by the caller and shared with its log line - this is a pile
        // of system calls, not a field read.
        "status": machine.json(),
        "update": config.update.clone(),
        "dockAutoHide": config.dock_auto_hide,
        // The system menu, as data. The tray's popup draws the same table: a Win32
        // menu cannot be rendered in a DOM, so the rows are the unit the two
        // presenters share, and a row added to the table cannot appear in one
        // surface and not the other.
        "menu": crate::overlay::tray::menu_entries(config.game_mode)
            .into_iter()
            .filter(|entry| entry.on_bar)
            .map(|entry| serde_json::json!({
                "id": entry.id,
                "label": entry.label,
                "separator": entry.separator_before,
                "checked": entry.checked,
            }))
            .collect::<Vec<_>>(),
    })
}

/// The same state as a message for `PostWebMessageAsJson`.
fn bar_state_json(
    config: &BarConfig,
    native: bool,
    machine: &crate::status::Status,
) -> String {
    serde_json::json!({
        "t": "barState",
        "v": bar_state_value(config, native, machine),
    })
    .to_string()
}

/// Send one message to the page, fire-and-forget.
fn post_json(webview: &WebView, json: impl std::fmt::Display) {
    let json = json.to_string();
    let wv2 = webview.webview();
    let wide: Vec<u16> = json.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if let Err(error) =
            wv2.PostWebMessageAsJson(windows_core::PCWSTR::from_raw(wide.as_ptr()))
        {
            crate::logging::warn(&format!("[nex][bar] post failed: {error:?}"));
        }
    }
}

/// Spawn the bar and return the channel that changes it.
///
/// Started even when the setting is off at launch, and idle until it is turned on:
/// one owner of the window's lifetime is easier to be sure of than a thread that is
/// started later from somewhere else.
pub fn spawn(
    config: BarConfig,
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
) -> Sender<BarConfig> {
    let (tx, rx) = channel::<BarConfig>();
    let _ = std::thread::Builder::new()
        .name("nex-bar".into())
        .spawn(move || {
            // A panic here used to leave the strip, the dock and the taskbar
            // gate silently dead with no line anywhere. Catch it, drop the
            // availability flags so the gate restores Explorer, and say why.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(config, rx, actions)
            }));
            if let Err(payload) = result {
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|text| text.to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_string());
                BAR_SHOWN.store(false, Ordering::Relaxed);
                BAR_AVAILABLE.store(false, Ordering::Relaxed);
                crate::logging::warn(&format!("[nex][bar] thread PANICKED: {message}"));
            }
        });
    tx
}

fn run(
    initial: BarConfig,
    rx: Receiver<BarConfig>,
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
) {
    let mut config = initial;
    let mut window: Option<BarWindow> = None;
    let mut pointer_on_strip = false;
    let mut menu_open = false;
    // Edge detection for a click outside the popup: the window never activates,
    // so there is no focus loss to close it on.
    let mut mouse_down = false;
    let mut last_status = std::time::Instant::now();
    let mut shown = false;
    let mut show_failure_reported = false;
    // Last native reading pushed to the page. None forces the first push after the
    // window appears, so a bar whose pane landed before the window did still drops
    // its surface. The pane is built on the worker's schedule, not this thread's,
    // so the flip is polled here rather than decided once at creation.
    let mut last_native: Option<bool> = None;
    // The look last handed to the worker: material plus the solid fill, as one
    // decision. Sending either half alone let a theme change land as
    // material-then-colour, which is the hop the user saw before it settled.
    let mut last_look: Option<(PanelMaterial, u32)> = None;

    loop {
        // The heartbeat the taskbar gate reads: a strip that stops answering
        // must not keep Explorer hidden.
        BAR_HEARTBEAT_MS.store(now_ms(), Ordering::Relaxed);
        pump_messages();

        let mut restyle = false;
        while let Ok(cfg) = rx.try_recv() {
            if cfg != config {
                restyle |= cfg.background != config.background || cfg.theme != config.theme;
                config = cfg;
            }
        }

        if !config.enabled {
            // Off for good: the gate must not lean on a bar that will not return.
            BAR_AVAILABLE.store(false, Ordering::Relaxed);
        }
        // Fullscreen is the foreground window's rect, not the shell's busy
        // state: see bar_should_show.
        let fullscreen = crate::window_list::foreground_is_fullscreen();
        let wanted = bar_should_show(&config, fullscreen);
        // The pane paints every look now, so it is shown whenever the strip is.
        crate::overlay::refraction::set_bar_glass_shown(wanted);
        // One look per change: the material and the fill travel together, and a
        // repeat tick sends nothing.
        let look = (
            bar_panel_material(config.background),
            bar_colour(&config),
        );
        if last_look != Some(look) {
            last_look = Some(look);
            crate::overlay::refraction::set_bar_look(look.0, look.1);
        }

        if wanted && window.is_none() {
            match BarWindow::create(&config, actions.clone()) {
                Ok(w) => {
                    // `shown` stays false until `show()` runs below. Setting it
                    // here is how this phase shipped a window that was created,
                    // reserved its edge and was never shown: `show()` is guarded
                    // on `!shown`, so the tick that created the window was also
                    // the tick that made the reveal unreachable. The strip held
                    // the edge and painted the desktop, which reads as paint in
                    // the wrong layer and is actually no show at all.
                    //
                    // Publish before showing: the glass worker puts the pane
                    // behind this window, and it reads the slot per pass. A handle
                    // nobody has is the flat strip again - the lens cannot be
                    // built against a window that does not exist.
                    crate::overlay::refraction::set_bar_window(w.hwnd.0 as isize);
                    window = Some(w);
                }
                Err(error) => {
                    // Once per attempt, not once per tick: the poll below is a
                    // second apart and this would otherwise be a line a second for
                    // as long as the edge stayed taken.
                    crate::logging::warn(&format!("[nex][bar] not shown: {error}"));
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    continue;
                }
            }
        }

        if let Some(w) = window.as_mut() {
            if restyle {
                let native = glass_native(&config);
                w.restyle(&config, native);
                last_native = Some(native);
            }
            // The page leaves the capture while the pane is live and samples it,
            // so the strip's own contents are never in its own glass (CIQ-351).
            w.sync_capture_exclusion(look.0);
            if wanted && !shown {
                if w.show() {
                    shown = true;
                    show_failure_reported = false;
                    BAR_SHOWN.store(true, Ordering::Relaxed);
                    // It presented: from here the gate may trust it even when a
                    // fullscreen app makes it hide again.
                    BAR_AVAILABLE.store(true, Ordering::Relaxed);
                    w.raise_page();
                    crate::logging::info(&format!(
                        "[nex][bar] shown, top edge reserved ({}px)",
                        bar_height_px(w_dpi())
                    ));
                } else if !show_failure_reported {
                    // Once per failed run, not once per poll.
                    show_failure_reported = true;
                    crate::logging::warn("[nex][bar] could not show; will retry");
                }
            } else if !wanted && shown {
                w.release();
                shown = false;
                BAR_SHOWN.store(false, Ordering::Relaxed);
                if config.enabled {
                    crate::logging::info("[nex][bar] hidden: a fullscreen app owns the screen");
                } else {
                    crate::logging::info("[nex][bar] hidden: turned off in settings");
                }
            }
            // A click on the strip is a command the page leaves behind, taken
            // here: the host owns what an action means, so the bar and the panel
            // cannot disagree about it. Only read while the pointer is on the
            // strip, which is the only place a click can start from - an
            // `evaluate_script` per second for a bar nobody is touching is a cost
            // with no answer at the other end.
            pointer_on_strip = w.pointer_on_strip();
            // Read while the pointer is on the strip - the only place a click can
            // start from - and while a popup is open, because the menu hangs below
            // the strip and choosing a row happens outside it.
            menu_open = w.menu_rect.is_some();
            // A click outside the bar goes to another window; a no-activate bar
            // never hears about it as focus loss. The button state is polled
            // while the popup is open, and a fresh press outside both the strip
            // and the popup asks the page to close it.
            let pointer_down = unsafe {
                use windows::Win32::UI::Input::KeyboardAndMouse::{
                    GetAsyncKeyState, VK_LBUTTON,
                };
                GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000 != 0
            };
            if menu_open && pointer_down && !mouse_down && w.cursor_outside_popup() {
                w.dismiss_popup();
            }
            mouse_down = pointer_down;
            if pointer_on_strip || menu_open {
                w.take_page_command();
            }
            w.drain_page_command(&config, w.actions.clone());
            // The brightness worker reports a refusal from its own thread; tell
            // the page once so the dead row goes away.
            if BRIGHTNESS_DIRTY.swap(false, Ordering::Relaxed) {
                let native = glass_native(&config);
                w.push_state(&config, native);
            }
            // Status is not an event: it changes when the cable moves, not when a
            // message arrives, so it is re-read on its own slow clock rather than
            // waiting for something else to force a push.
            if shown && last_status.elapsed() >= STATUS_POLL {
                last_status = std::time::Instant::now();
                let native = glass_native(&config);
                w.push_state(&config, native);
            }
            // The worker tells us when its pane is behind the strip - or stops. A
            // flip is one message: the page drops `--bar-surface` when there is
            // glass, and paints the opaque token again when there is not.
            let native = glass_native(&config);
            if last_native != Some(native) {
                last_native = Some(native);
                crate::logging::info(&format!(
                    "[nex][bar] native={native} live={} opaque={} enabled={}",
                    crate::overlay::refraction::bar_glass_live(),
                    config.background.is_opaque(),
                    config.enabled,
                ));
                // The page is the chrome layer and stays up: it draws the strip's
                // contents over the pane, so hiding it - then showing it again -
                // is what made an opaque bar a transparent hole. WebView2 restores
                // its child HWND on its own schedule, so visibility is not ours to
                // toggle; only the pane's cloak is. Raising after the push keeps
                // the surface from landing over the contents the push just set.
                w.push_state(&config, native);
                w.raise_page();
                // Read back what the page actually applied. "The host sent
                // native=true" and "the page heard it" are the two halves a
                // flat strip can fail between, and only the second is visible.
                w.probe_native();
            }
        }

        // Wait for the next poll, but keep pumping the thread's message queue
        // while we do. WebView2 delivers its async work - the result of an
        // `ExecuteScript`, an incoming `postMessage` - through this thread's
        // queue, and one `PeekMessage` burst per second left the bar's page
        // unable to hear the host at all: `native` stayed painted over a live
        // pane because the page never learned the pane was there.
        //
        // `MsgWaitForMultipleObjects` blocks until a message arrives rather than
        // spinning, so this is a wakeup source only when there is work, not 250
        // wakeups a second of our own making.
        let slice = if pointer_on_strip || menu_open {
            HOVER_POLL_MS
        } else if shown {
            VISIBLE_POLL_MS
        } else {
            FULLSCREEN_POLL_MS
        };
        wait_pumping(std::time::Duration::from_millis(slice));
    }
}

/// Sleep for `total`, pumping the thread's message queue as it goes.
///
/// The bar's WebView2 lives on this thread, so its async callbacks are messages
/// in this queue. Blocking on anything else - a plain `sleep` - starves them.
fn wait_pumping(total: std::time::Duration) {
    use windows::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjects, QS_ALLINPUT};

    let deadline = std::time::Instant::now() + total;
    loop {
        pump_messages();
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

/// DPI of the bar's monitor, read fresh because a window can move displays.
fn w_dpi() -> u32 {
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    unsafe { GetDpiForSystem() }.max(96)
}

/// The display refused a brightness change this session.
///
/// `status::brightness()` only offers a level after a no-op set succeeds, but
/// DDC/CI can answer the probe and refuse the real level. Once is enough: the
/// row is suppressed rather than inviting the same dead drag every ten seconds.
static BRIGHTNESS_REFUSED: AtomicBool = AtomicBool::new(false);
/// A refusal landed and the page has not been told yet.
static BRIGHTNESS_DIRTY: AtomicBool = AtomicBool::new(false);
/// The one worker that talks to the monitor, and the last level asked for.
static BRIGHTNESS_TX: std::sync::OnceLock<Sender<u8>> = std::sync::OnceLock::new();

/// Set the display's brightness off the bar thread.
///
/// DDC/CI is a monitor round trip: on a display that answers slowly - or not
/// at all - the call blocks for seconds, and this thread also owns the strip's
/// WebView, so blocking it froze the pointer while the slider moved. One
/// worker owns the call and drains the channel to the newest value, so a drag
/// cannot queue a hundred monitor writes behind itself.
fn request_brightness(percent: u8) {
    let tx = BRIGHTNESS_TX.get_or_init(|| {
        let (tx, rx) = channel::<u8>();
        let _ = std::thread::Builder::new()
            .name("nex-brightness".into())
            .spawn(move || {
                while let Ok(mut latest) = rx.recv() {
                    while let Ok(next) = rx.try_recv() {
                        latest = next;
                    }
                    if let Err(error) = crate::status::set_brightness(latest) {
                        BRIGHTNESS_REFUSED.store(true, Ordering::Relaxed);
                        BRIGHTNESS_DIRTY.store(true, Ordering::Relaxed);
                        crate::logging::warn(&format!("[nex][bar] brightness: {error}"));
                    }
                }
            });
        tx
    });
    let _ = tx.send(percent);
}

/// Worker-owned bar window.
struct BarWindow {
    hwnd: HWND,
    /// Whether the shell currently reserves the edge for us.
    registered: bool,
    /// The page inside the reserved edge, built here on this thread.
    ///
    /// Not on the host thread: that is where the panel's environment is built, and
    /// putting the bar's page beside it blocked the UI thread for 7.7 s on the first
    /// bar (`ui_cmd_slow cmd=BarWindow ms=7753`). The hazard the host thread was
    /// avoiding is *concurrent* creation over one user-data folder, not creation
    /// from another thread, so `overlay::lock_webview_build` serialises every
    /// creation in the process and the bar's page can be built where its window is.
    page: Option<WebView>,
    /// The runtime's event channel: what a bar action becomes.
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
    /// Where the open popup is, in device-independent pixels, or `None` when it is
    /// closed. The page measures it; the host only converts it to device pixels for
    /// the region, because only the page knows how tall its rows came out.
    menu_rect: Option<crate::overlay::ipc::RectDips>,
    /// Whether an `evaluate_script` asking the page for its command is still in
    /// flight. The callback answers on the page's clock; without this the loop
    /// started a new evaluation every 50 ms and let them pile up.
    pending_read: std::sync::Arc<AtomicBool>,
    /// The commands the page left behind.
    ///
    /// `evaluate_script_with_callback` answers on the page's clock, not this loop's,
    /// so a command cannot be returned from the call that asked for it: the callback
    /// parks it here and the next pass takes it. The loop runs at least once per
    /// `HOVER_POLL_MS` while the pointer is on the strip, which is faster than a
    /// person can see. A list rather than one slot because one click can produce
    /// two: closing a menu and running its row are separate commands.
    pending: std::sync::Arc<std::sync::Mutex<Vec<crate::overlay::ipc::BarCommand>>>,
    /// The capture affinity last asked for (`Some(true)`: excluded), whether or
    /// not it landed - a refusal is logged once, not retried every tick.
    capture_excluded: Option<bool>,
}

/// The bar's own HWND, wearing the handle trait `wry` asks for.
///
/// The window is created by this thread and lives for the life of the process:
/// hiding is `ShowWindow(SW_HIDE)`, and nothing but the process ending destroys it
/// - which takes the page with it.
struct BarParent(isize);

impl wry::raw_window_handle::HasWindowHandle for BarParent {
    fn window_handle(
        &self,
    ) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        use wry::raw_window_handle::{
            HandleError, RawWindowHandle, Win32WindowHandle, WindowHandle,
        };
        let Some(hwnd) = std::num::NonZeroIsize::new(self.0) else {
            return Err(HandleError::Unavailable);
        };
        let handle = Win32WindowHandle::new(hwnd);
        // SAFETY: see `BarParent` - the HWND outlives the page.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

impl BarWindow {
    fn create(
        config: &BarConfig,
        actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
    ) -> Result<Self, String> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HINSTANCE;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;


        let instance: HINSTANCE =
            unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e:?}"))? }
                .into();

        let class_name: Vec<u16> = "NexBar"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_proc),
            hInstance: instance,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            // No class brush: the shell must not erase this window with a GDI
            // colour. The strip is transparent until the bar's WebView2 page
            // paints it, and a class brush would paint over the page.
            hbrBackground: Default::default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // A second registration for the same class is a no-op, so a bar that was
        // released and shown again does not have to know whether it got here first.
        unsafe { RegisterClassW(&class) };

        // WS_EX_NOACTIVATE: the bar must never take focus from what the user is
        // typing into. WS_EX_TOOLWINDOW keeps it out of Alt+Tab, which is what
        // separates a bar from a window. NOT WS_EX_TRANSPARENT: the bar owns its
        // 30px and consumes clicks there, so a click cannot fall through to the
        // desktop or the app and deactivate it - the dark frame - while
        // `MA_NOACTIVATE` keeps the click from activating the bar itself. The
        // paint is still the glass beneath; this window only holds the edge.
        // No redirection bitmap: see `bar_ex_style` - it is what lets the page
        // leave the capture without blacking the strip.
        let ex = bar_ex_style();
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

        let mut window = Self {
            hwnd,
            registered: false,
            page: None,
            actions,
            menu_rect: None,
            pending_read: std::sync::Arc::new(AtomicBool::new(false)),
            pending: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            capture_excluded: None,
        };
        window.reserve()?;
        window.apply_position()?;
        window.build_page(&config)?;
        Ok(window)
    }

    /// Build the page inside the window, and seed it with the strip's palette.
    ///
    /// The palette is injected as an initialization script rather than waiting for
    /// the first `PostWebMessageAsJson`, because the first paint is exactly the one
    /// a pixel test reads: a strip that shows transparent and corrects itself one
    /// message later is the gap, not the fix.
    fn build_page(&mut self, config: &BarConfig) -> Result<(), String> {
        let actions = self.actions.clone();
        let native = glass_native(config);
        let machine = crate::status::read();
        crate::logging::info(&format!(
            "[nex][bar] page seeded native={native} (live={}, opaque={})",
            crate::overlay::refraction::bar_glass_live(),
            config.background.is_opaque(),
        ));
        let init = [
            "window.__NEX_BAR_STATE__ = ",
            &bar_state_value(config, native, &machine).to_string(),
            ";\n",
            // A page that never ran leaves a flat strip and says nothing. Report
            // the failure on the only channel the host can read.
            "window.addEventListener('error', function (e) { try { window.chrome.webview.postMessage({ t: 'barError', m: String(e.message), s: String(e.filename) + ':' + e.lineno }); } catch (_) {} });\n",
            "try { window.chrome.webview.postMessage({ t: 'barInit', state: window.__NEX_BAR_STATE__ }); } catch (_) {}\n",
        ]
        .concat();
        // Serialised across the process: the panel and the settings window create
        // their environments on the host thread, and two creations over one
        // user-data folder at once is `ERROR_INVALID_STATE`.
        let _env = crate::overlay::lock_webview_build();
        let page = WebViewBuilder::new()
            .with_initialization_script(DISABLE_NATIVE_CONTEXT_MENU)
            .with_initialization_script(init)
            .with_additional_browser_args(WEBVIEW_BROWSER_ARGS)
            .with_ipc_handler(move |req| {
                // Two kinds of traffic on one channel: what the page applied, and
                // what the user asked the bar to do. The page owns neither decision
                // - it reports the first and requests the second - so the strip
                // cannot disagree with the panel about what "settings" means, and
                // an action the runtime does not know is logged rather than dropped
                // silently.
                let body = req.body();
                crate::logging::info(&format!("[nex][bar] ipc received {body}"));
                match crate::overlay::ipc::parse_bar_action(body) {
                    Some(action) => dispatch_bar_action(&actions, action),
                    None => {
                        // The page reports back what it applied, so a strip that is
                        // still painting its token can be told apart from one the
                        // host never told to drop it.
                        crate::logging::info(&format!("[nex][bar] page applied {body}"));
                    }
                }
            })
            .with_background_color((0, 0, 0, 0))
            .with_url("nexasset://localhost/bar.html")
            .with_custom_protocol("nexasset".into(), move |_id, request| {
                crate::overlay::host::serve_asset(request, false)
            })
            .build(&BarParent(self.hwnd.0 as isize))
            .map_err(|e| format!("CreateWebView(bar) failed: {e}"))?;
        // Start visible on the controller always: `put_IsVisible(false)` then
        // `true` does not reliably restore a visual-hosting page (the WRY child
        // stayed hidden and the strip went a transparent hole in opaque mode).
        // Visibility is the child window's alone, toggled in `set_page_visible`.
        let _ = page.set_visible(true);
        self.page = Some(page);
        Ok(())
    }

    /// Is the pointer on the strip?
    ///
    /// The strip's page is a child window, so the parent never sees the mouse
    /// move over it and cannot track a hover. The cursor position can be asked
    /// for directly, and against the strip's own rect it is the answer a hover
    /// flag would have carried.
    fn pointer_on_strip(&self) -> bool {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            return false;
        }
        let mut rect = RECT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(
            self.hwnd,
            &mut rect,
        ) }
        .is_err()
        {
            return false;
        }
        // The window is BAR_MENU_AREA_DIP taller than the strip so a popup has
        // room to draw. The pointer only counts as "on the strip" in the strip's
        // own band - the rest is popup room, and when no popup is open it is
        // another app's screen, not ours to poll at 16 ms.
        let strip_h = bar_height_px(unsafe {
            windows::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd)
        });
        point.x >= rect.left
            && point.x < rect.right
            && point.y >= rect.top
            && point.y < rect.top + strip_h
    }

    /// Is the cursor outside both the strip and the open popup?
    ///
    /// The popup rectangle is in page DIPs; the window origin and DPI turn it
    /// into screen pixels. Anything else - another app, the desktop, the empty
    /// popup room - is outside and closes the popup.
    fn cursor_outside_popup(&self) -> bool {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

        let Some(popup) = self.menu_rect else {
            return false;
        };
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            return false;
        }
        let mut window = RECT::default();
        if unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut window)
        }
        .is_err()
        {
            return false;
        }
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let scale = |value: i32| (value * dpi + 48) / 96;
        let strip_h = bar_height_px(dpi as u32);
        let in_strip = point.x >= window.left
            && point.x < window.right
            && point.y >= window.top
            && point.y < window.top + strip_h;
        let left = window.left + scale(popup.x);
        let top = window.top + scale(popup.y);
        let in_popup = point.x >= left
            && point.x < left + scale(popup.width)
            && point.y >= top
            && point.y < top + scale(popup.height);
        !in_strip && !in_popup
    }

    /// Ask the page to close its open popup through its own close path.
    fn dismiss_popup(&self) {
        if let Some(page) = self.page.as_ref() {
            let _ = page.evaluate_script(
                "window.__NEX_BAR_CLOSE_POPUP__ && window.__NEX_BAR_CLOSE_POPUP__()",
            );
        }
    }

    /// Take one pending command the page left behind.
    ///
    /// The transports that were supposed to carry this are both dead: the page's
    /// `chrome.webview.postMessage` never reaches `with_ipc_handler`, and a
    /// `fetch` to the custom scheme never reaches the protocol handler (no
    /// `/bar/action` line in the asset log). `evaluate_script_with_callback` is
    /// the one channel proven to work both ways - the palette read-back crosses
    /// it - so the page leaves a command in `window.__NEX_BAR_CMD__` and this takes
    /// it, clearing it in the same script so a click cannot fire twice.
    fn take_page_command(&mut self) {
        // Two slots, drained together: the popup rectangle and the last action.
        // They are separate because one click can set both - a menu row closes
        // its popup and then runs - and a single slot kept only the last, which
        // left the window's region expanded with nothing in front of it.
        // The array is returned as a value, not stringified: the callback already
        // hands back the result's JSON, so `JSON.stringify(out)` arrived as one
        // string ("[\"menu|updates\"]") and every click was dispatched as an
        // action with that literal name. The page and the host agree on a list.
        const JS: &str = "(function(){var out=[];var popup=window.__NEX_BAR_POPUP__||'';var cmd=window.__NEX_BAR_CMD__||'';window.__NEX_BAR_POPUP__='';window.__NEX_BAR_CMD__='';if(popup)out.push(popup);if(cmd)out.push(cmd);return out;})()";
        // One read in flight at a time. The callback answers on the page's
        // clock, so starting a new evaluation every poll put a growing queue of
        // script calls between the click and its answer.
        if self.pending_read.swap(true, Ordering::Relaxed) {
            return;
        }
        let Some(page) = self.page.as_ref() else {
            self.pending_read.store(false, Ordering::Relaxed);
            return;
        };
        let pending = self.pending.clone();
        let done = self.pending_read.clone();
        let result = page.evaluate_script_with_callback(JS, move |value| {
            done.store(false, Ordering::Relaxed);
            // The callback hands back the *JSON text* of the result, not the
            // string: an empty command arrives as `""`, two quote characters,
            // which is not empty and was being dispatched as an action named
            // `""` on every pass. Decode it, and fall back to the raw text only
            // when it is not JSON at all.
            let names: Vec<String> = match serde_json::from_str::<serde_json::Value>(&value) {
                Ok(serde_json::Value::Array(items)) => items
                    .into_iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect(),
                // A page from before the split answers with one bare string.
                Ok(serde_json::Value::String(s)) => vec![s],
                _ => return,
            };
            let mut commands = Vec::new();
            for name in names {
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }
                if let Some(command) = crate::overlay::ipc::parse_bar_command(name) {
                    commands.push(command);
                }
            }
            if commands.is_empty() {
                return;
            }
            if let Ok(mut slot) = pending.lock() {
                slot.extend(commands);
            }
        });
        if result.is_err() {
            // The callback never registered, so nothing will clear the flag.
            self.pending_read.store(false, Ordering::Relaxed);
        }
    }

    /// Take the command the page left, now that its callback has answered.
    ///
    /// The popup's rectangle is the only command that changes the window: it makes
    /// the strip's window clickable below the strip, which is the one thing a 30 px
    /// window cannot offer a popup that hangs below it.
    fn drain_page_command(
        &mut self,
        config: &BarConfig,
        actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
    ) {
        let commands: Vec<_> = self
            .pending
            .lock()
            .map(|mut slot| std::mem::take(&mut *slot))
            .unwrap_or_default();
        for command in commands {
            match command {
                crate::overlay::ipc::BarCommand::Popup(rect) => {
                    crate::logging::info(&format!(
                        "[nex][bar] popup {}x{} at {},{}",
                        rect.width, rect.height, rect.x, rect.y
                    ));
                    self.menu_rect = Some(rect);
                    self.apply_region();
                }
                crate::overlay::ipc::BarCommand::PopupClosed => {
                    crate::logging::info("[nex][bar] popup closed");
                    self.menu_rect = None;
                    self.apply_region();
                }
                // A volume change is not an event the runtime handles: it is the
                // machine's state moving, so it is applied here and the strip is
                // repainted from a fresh read rather than from what the page guesses the
                // new level is.
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::Volume(percent)) => {
                    // No push: the page is already showing the value under the
                    // user's hand, and a full state read here (network, radios,
                    // devices, mixer) is what made the strip stutter while the
                    // slider moved. The ten-second poll corrects it.
                    crate::status::set_volume(percent);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::Radio {
                    kind,
                    on,
                }) => {
                    // Switched on the worker that owns the WinRT apartment; the page is
                    // repainted from the next read, not from what it just asked for.
                    crate::logging::info(&format!("[nex][bar] radio {kind} -> {on}"));
                    crate::status::set_radio(&kind, on);
                }
                crate::overlay::ipc::BarCommand::Action(
                    crate::overlay::ipc::BarAction::Brightness(percent),
                ) => {
                    // Off this thread: a monitor round trip can block for
                    // seconds, and this thread is the strip's WebView.
                    request_brightness(percent);
                }
                crate::overlay::ipc::BarCommand::Action(
                    crate::overlay::ipc::BarAction::AppVolume { id, percent },
                ) => {
                    // Applied on the worker that owns the COM apartment. The page
                    // is already showing this level, so no state read here.
                    crate::status::set_app_volume(&id, percent);
                    crate::logging::info(&format!("[nex][bar] app volume {percent}%"));
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::Dnd(on)) => {
                    if let Err(error) = crate::status::set_dnd(on) {
                        crate::logging::warn(&format!("[nex][bar] do not disturb: {error}"));
                    }
                    let native = glass_native(config);
                    self.push_state(config, native);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::Mute(muted)) => {
                    // The page flips its own icon on the click; the endpoint is
                    // the worker's to change.
                    crate::status::set_muted(muted);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::MicVolume(percent)) => {
                    crate::status::set_mic_volume(percent);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::MicMute(muted)) => {
                    crate::status::set_mic_muted(muted);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::SetDevice(id)) => {
                    // Applied on the audio worker, which owns the COM apartment.
                    // The page marks the row active at once; a refusal is logged
                    // there and the next state push puts the mark back.
                    crate::status::set_default_device(&id);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::DismissNotification(id)) => {
                    crate::status::dismiss_notification(id);
                }
                crate::overlay::ipc::BarCommand::Action(crate::overlay::ipc::BarAction::ClearNotifications) => {
                    crate::status::clear_notifications();
                }
                crate::overlay::ipc::BarCommand::Action(action) => dispatch_bar_action(&actions, action),
            }
        }
    }

    /// Push the strip's palette to the page.
    ///
    /// Two carriers, because one of them is not reliable on this thread: the
    /// message reaches `bar.js` only if its listener registered, and the bar's
    /// page reports nothing back - no `barInit`, no `barError`, no `barApplied` -
    /// so the surface stayed painted while the pane was live. `evaluate_script`
    /// runs even when messaging does not, so it writes the same attribute the
    /// page would, and the strip drops its surface either way.
    fn push_state(&self, config: &BarConfig, native: bool) {
        if let Some(page) = self.page.as_ref() {
            // One reading: this is a pile of system calls, and it used to be run
            // three times per push (once for the page, twice for this log line).
            let mut machine = crate::status::read();
            if BRIGHTNESS_REFUSED.load(Ordering::Relaxed) {
                machine.brightness = None;
            }
            let json = bar_state_json(config, native, &machine);
            // The adapters and their networks, on the one line a support report
            // already carries: "the network panel is empty" is answered here without
            // asking anyone to open it.
            let networks = machine
                .networks
                .iter()
                .map(|adapter| match &adapter.ssid {
                    Some(ssid) => format!("{}:{ssid}", adapter.name),
                    None => adapter.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(",");
            // The machine state, on the line a support report already carries: an empty
            // Control Center is answered here without asking anyone to open it.
            let radios = machine
                .radios
                .iter()
                .map(|radio| format!("{}:{}", radio.kind, if radio.on { "on" } else { "off" }))
                .collect::<Vec<_>>()
                .join(",");
            crate::logging::info(&format!(
                "[nex][bar] push native={native} bytes={} net=\"{networks}\" radios=[{radios}] bright={:?} dnd={} priv=mic:{} cam:{} audio={:?} mic={:?} apps={} devs={}/{}",
                json.len(),
                machine.brightness,
                machine.dnd,
                machine.privacy.microphone,
                machine.privacy.camera,
                machine.audio.map(|audio| audio.percent),
                machine.microphone.map(|mic| mic.percent),
                machine.app_volumes.len(),
                machine.output_devices.len(),
                machine.input_devices.len(),
            ));
            post_json(page, json);
            let js = format!(
                "document.documentElement.dataset.barNative = \"{}\";",
                if native { "true" } else { "false" }
            );
            if let Err(error) = page.evaluate_script(&js) {
                crate::logging::warn(&format!(
                    "[nex][bar] native eval failed: {error:?}"
                ));
            }
        } else {
            crate::logging::warn("[nex][bar] push skipped: no page");
        }
    }

    /// Keep the page's capture affinity in step with the pane (CIQ-351).
    ///
    /// Cheap and idempotent like the host's `sync_capture_exclusion`: the flag is
    /// touched only when the answer changes. What landed is published to the
    /// worker, whose blackout guard needs to know which frames were taken
    /// without the page.
    fn sync_capture_exclusion(&mut self, material: PanelMaterial) {
        let blacked_out = crate::overlay::refraction::bar_exclusion_blacked_out();
        let want = bar_capture_exclusion_needed(
            material,
            crate::overlay::refraction::bar_glass_live(),
            capture_kept_visible(),
            blacked_out,
        );
        if self.capture_excluded == Some(want) {
            return;
        }
        self.capture_excluded = Some(want);
        let landed = crate::overlay::refraction::set_capture_exclusion(self.hwnd.0 as isize, want);
        crate::overlay::refraction::note_bar_page_excluded(want && landed);
        let why = if want {
            "the pane samples the desktop"
        } else if blacked_out {
            "exclusion blacked the strip"
        } else if capture_kept_visible() {
            "NEX_BAR_CAPTURE_VISIBLE (verification only)"
        } else {
            "no live lens behind it"
        };
        crate::logging::info(&format!(
            "[nex][bar] page {} capture ({why}){}",
            if want { "excluded from" } else { "visible to" },
            if landed { "" } else { " - NOT applied" },
        ));
    }

    /// Put the page above the pane.
    ///
    /// Two windows, two layers: the pane is the surface (the refracted desktop, or
    /// a solid fill in the opaque modes) and the page is the chrome drawn on it.
    /// Both are topmost, so ordering among them is by insertion, and the worker
    /// inserts the pane's window when it builds it - which put the surface back
    /// over the contents. Raising the page after every show and every native flip
    /// keeps the strip composed in that order. `SWP_NOACTIVATE`: taking focus here
    /// would deactivate the window the user is typing into.
    fn raise_page(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    /// One-shot diagnostic: read back what the page actually applied.
    ///
    /// `data-bar-native` is the fact that decides whether the strip paints its
    /// token, and it is not visible from Rust. Evaluating it and logging the
    /// answer is how "the host sent native=true" is told apart from "the page
    /// heard it" - the two halves a flat strip can fail between.
    fn probe_native(&self) {
        if let Some(page) = self.page.as_ref() {
            let _ = page.evaluate_script_with_callback(
                "(document.documentElement.dataset.barNative || 'unset')",
                |value| {
                    crate::logging::info(&format!(
                        "[nex][bar] page native={value} (read back)"
                    ));
                },
            );
        }
    }

    /// The work area's top edge, used to notice a stale AppBar reservation.
    fn work_area_top() -> i32 {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

        let mut rect = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                &mut rect as *mut _ as *mut core::ffi::c_void,
                0,
            );
        }
        rect.top
    }

    /// Drop every AppBar registration this window left behind.
    ///
    /// A registration that was not removed shifts the next one down by a strip
    /// height, so the reserved band grows on every show/hide cycle - it reached
    /// 480 px (sixteen strips) here. Removing until the shell stops giving space
    /// back clears a stack left by earlier cycles, not just one registration.
    fn clear_stale_reservations(&mut self) {
        let before = Self::work_area_top();
        for _ in 0..64 {
            let top = Self::work_area_top();
            let mut data = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                ..Default::default()
            };
            unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
            if Self::work_area_top() >= top {
                break;
            }
        }
        let after = Self::work_area_top();
        if after != before {
            crate::logging::info(&format!(
                "[nex][bar] cleared {}px of stale AppBar reservation",
                before - after
            ));
        }
        self.registered = false;
    }

    /// Register with the shell so the edge is reserved.
    fn reserve(&mut self) -> Result<(), String> {
        // Never register over a leftover: that is how the band stacked.
        self.clear_stale_reservations();
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            ..Default::default()
        };
        if unsafe { SHAppBarMessage(ABM_NEW, &mut data) } == 0 {
            return Err("the shell refused a new AppBar for the top edge".to_string());
        }
        self.registered = true;
        Ok(())
    }

    fn apply_position(&mut self) -> Result<(), String> {
        use windows::Win32::UI::HiDpi::GetDpiForWindow;

        let monitor = self.monitor_rect();
        let height = bar_height_px(unsafe { GetDpiForWindow(self.hwnd) });
        let mut rect = bar_rect(monitor, height);

        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uEdge: ABE_TOP,
            rc: rect,
            ..Default::default()
        };
        // QUERYPOS lets the shell shift us around existing AppBars and the taskbar.
        // It answers with the position it will allow; the height stays ours.
        unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut data) };
        rect.left = data.rc.left;
        rect.right = data.rc.right;
        rect.top = data.rc.top;
        rect.bottom = rect.top + height;
        data.rc = rect;
        unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
        let mut rect = data.rc;
        // The reserved edge is the strip; the window is taller so the popup has
        // somewhere to be drawn. `apply_region` trims the clickable area back to the
        // strip whenever the menu is closed.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let popup_room = (BAR_MENU_AREA_DIP * dpi + 48) / 96;
        rect.bottom = rect.top + height + popup_room;

        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                (rect.right - rect.left).max(1),
                (rect.bottom - rect.top).max(1),
                SWP_NOACTIVATE,
            )
            .map_err(|e| format!("SetWindowPos failed: {e:?}"))?;
        }
        self.apply_region();
        Ok(())
    }

    /// Make only the strip - and the popup, while it is open - clickable.
    ///
    /// A window region is a hit-test, not a paint: the page still lays out its full
    /// height, and the shell routes a click to whatever is under the region's
    /// complement. That is what keeps a menu from eating the title bar of the app
    /// beneath it, and it is the same mechanism that trimmed the glass pane's shadow
    /// band.
    fn apply_region(&self) {
        use windows::Win32::UI::HiDpi::GetDpiForWindow;

        let mut client = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut client) }.is_err() {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let strip_h = bar_height_px(dpi as u32);
        let scale = |value: i32| (value * dpi + 48) / 96;

        // SAFETY: both regions are created here and either combined into `strip`
        // or deleted; `strip` is handed to the window on success, which owns it.
        unsafe {
            let strip = CreateRectRgn(0, 0, client.right, strip_h);
            if strip.0.is_null() {
                return;
            }
            if let Some(popup) = self.menu_rect {
                let x = scale(popup.x);
                let y = scale(popup.y);
                let pane = CreateRectRgn(x, y, x + scale(popup.width), y + scale(popup.height));
                if !pane.0.is_null() {
                    let _ = CombineRgn(Some(strip), Some(strip), Some(pane), RGN_OR);
                    let _ = DeleteObject(pane.into());
                }
            }
            if SetWindowRgn(self.hwnd, Some(strip), true) == 0 {
                let _ = DeleteObject(strip.into());
            }
        }
    }

    /// Show the strip, and say whether it really is on screen.
    ///
    /// The caller uses the answer to decide whether the taskbar may be gated:
    /// a bar that failed to reserve its edge must not be treated as present.
    fn show(&mut self) -> bool {
        if !self.registered && self.reserve().is_err() {
            return false;
        }
        // Nothing is invalidated here: the window paints nothing and has no class
        // brush, so a repaint would be the shell erasing a surface that belongs to
        // the page phase 2 embeds.
        if self.apply_position().is_err() {
            return false;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool()
        }
    }

    /// Hide and hand the reserved space back.
    ///
    /// Unregistering is the part that matters: a hidden bar that keeps its strip
    /// leaves a fullscreen app with a top edge it cannot draw on.
    fn release(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        // `registered` can be false while a stale registration still exists
        // after a failed cycle, so the cleanup runs regardless of the flag.
        self.clear_stale_reservations();
    }

    /// Re-apply the geometry after a setting change.
    ///
    /// The window no longer holds a palette: `theme` and `background` reach the bar
    /// as CSS custom properties on its page, so nothing here needs repainting. The
    /// argument stays so the caller's shape does not change when the page arrives.
    fn restyle(&mut self, config: &BarConfig, native: bool) {
        let _ = self.apply_position();
        // The window no longer holds a palette: the page does, as CSS custom
        // properties, so a theme flip is one message rather than a repaint.
        self.push_state(config, native);
    }

    fn monitor_rect(&self) -> RECT {
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            info.rcMonitor
        } else {
            // No answer: stay on the primary monitor's width rather than asking for
            // a zero-width bar, which the shell refuses.
            RECT {
                left: 0,
                top: 0,
                right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
                bottom: 0,
            }
        }
    }
}

static PROBE_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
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
            let _ = actions.send(crate::overlay::model::OverlayEvent::Hotkey(0));
        }
        BarAction::Power => {
            // A surface over the launcher's own power panel, so the bar sends the
            // same lock/sleep/shut down/restart/sign out the panel does - and
            // the panel's confirmations still guard the destructive ones.
            crate::logging::info("[nex][bar] action power");
            let _ = actions.send(crate::overlay::model::OverlayEvent::ShowPowerView);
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
            crate::logging::info(&format!("[nex][bar] action launch {path}"));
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
                None => crate::logging::warn(&format!("[nex][bar] unknown menu row '{id}'")),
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
        BarAction::Unknown(what) => {
            crate::logging::warn(&format!("[nex][bar] unknown action '{what}'"));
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
        HTCLIENT, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, SetCursor, WM_MOUSEACTIVATE,
        WM_NCHITTEST, WM_SETCURSOR,
    };
    unsafe {
        match msg {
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
                crate::logging::info("[nex][bar] page got WM_MOUSEACTIVATE");
                LRESULT(MA_NOACTIVATE as isize)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
                crate::logging::info("[nex][bar] page got WM_LBUTTONDOWN - hit-test not passing");
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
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
    use super::PanelMaterial;
    use super::{
        bar_capture_exclusion_needed, bar_colour, bar_ex_style, bar_height_px, bar_rect,
        bar_should_show, classify, BarConfig, ScreenOwner, BAR_HEIGHT_DIP,
    };
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::Shell::{
        QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
        QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE,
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
        // Glass and Acrylic take the theme's own surface until they have a page, so
        // they do follow light and dark.
        let glass_light = BarConfig {
            theme: T::Light,
            ..cfg(true)
        };
        assert_ne!(bar_colour(&glass_light), bar_colour(&cfg(true)));
    }

    /// CIQ-351: the page leaves the capture exactly while the pane samples the
    /// desktop through it - a live lens or acrylic - and stays visible to
    /// screenshots otherwise.
    #[test]
    fn page_leaves_the_capture_only_under_a_live_sampling_pane() {
        for material in [PanelMaterial::Lens, PanelMaterial::Acrylic] {
            assert!(bar_capture_exclusion_needed(material, true, false, false));
            assert!(
                !bar_capture_exclusion_needed(material, false, false, false),
                "a lost pane leaves the page as the strip's only paint"
            );
            assert!(
                !bar_capture_exclusion_needed(material, true, true, false),
                "NEX_BAR_CAPTURE_VISIBLE keeps the strip readable by a screenshot"
            );
            assert!(
                !bar_capture_exclusion_needed(material, true, false, true),
                "a blacked-out exclusion is never retried"
            );
        }
        assert!(
            !bar_capture_exclusion_needed(PanelMaterial::Opaque, true, false, false),
            "a solid fill samples nothing, so the bar stays in screenshots"
        );
    }

    /// The page window is a composition window like the launcher's: no GDI
    /// redirection surface to come out black once it is excluded, and still a
    /// window that takes its own clicks without focus.
    #[test]
    fn page_window_has_no_redirection_surface() {
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        };
        let ex = bar_ex_style().0;
        for (flag, name) in [
            (WS_EX_NOREDIRECTIONBITMAP.0, "NOREDIRECTIONBITMAP"),
            (WS_EX_NOACTIVATE.0, "NOACTIVATE"),
            (WS_EX_TOOLWINDOW.0, "TOOLWINDOW"),
            (WS_EX_TOPMOST.0, "TOPMOST"),
        ] {
            assert_ne!(ex & flag, 0, "missing {name}");
        }
        assert_eq!(
            ex & WS_EX_LAYERED.0,
            0,
            "a layered page is a different capture path"
        );
        assert_eq!(ex & WS_EX_TRANSPARENT.0, 0, "the page owns its clicks");
    }
}
