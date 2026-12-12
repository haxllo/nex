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

pub(crate) mod presentation;
#[cfg(feature = "gpui-panel")]
pub(super) mod native;
mod host_lens;
mod refresh;
mod region;
pub(crate) mod reservation;
use presentation::BarPresentation;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use wry::{WebView, WebViewBuilder, WebViewExtWindows, WebViewBuilderExtWindows};

use super::host::{DISABLE_NATIVE_CONTEXT_MENU, WEBVIEW_BROWSER_ARGS};
use super::refraction::PanelMaterial;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Shell::{
    QUNS_ACCEPTS_NOTIFICATIONS,
    QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME,
    QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, DispatchMessageW, LoadCursorW, PeekMessageW,
    PostQuitMessage, RegisterClassW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MSG, PM_REMOVE, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BarTheme {
    /// `glass`, `acrylic` or `opaque` - what `bar.css` hangs its rim on.
    pub material: &'static str,
    /// `dark` or `light` - the token set around the strip.
    pub theme: &'static str,
    /// Popup ink follows its own saved surface, not the strip's sampled wallpaper.
    #[serde(rename = "popupTheme")]
    pub popup_theme: &'static str,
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
        popup_theme: if light { "light" } else { "dark" },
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

/// Only the WebView uses this transport; GPUI can consume the snapshot directly.
#[derive(serde::Serialize)]
struct BarMessage<'a> {
    t: &'static str,
    v: BarPresentation<'a>,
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

fn run(
    initial: BarConfig,
    rx: Receiver<BarConfig>,
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
) {
    let mut config = initial;
    let mut window: Option<BarWindow> = None;
    let mut pointer_on_strip = false;
    let mut menu_open = false;
    let mut popup_escape_down = false;
    // Edge detection for a click outside the popup: the window never activates,
    // so there is no focus loss to close it on.
    let mut mouse_down = false;
    let mut shown = false;
    let mut show_failure_reported = false;
    let mut retry_create_at = None;
    // Last native reading pushed to the page. None forces the first push after the
    // window appears, so a bar whose pane landed before the window did still drops
    // its surface. The pane is built on the worker's schedule, not this thread's,
    // so the flip is polled here rather than decided once at creation.
    let mut last_native: Option<bool> = None;
    // The look last handed to the worker: material plus the solid fill, as one
    // decision. Sending either half alone let a theme change land as
    // material-then-colour, which is the hop the user saw before it settled.
    let mut last_look: Option<(PanelMaterial, u32)> = None;

    'owner: loop {
        // A hung owner must never keep Explorer hidden.
        BAR_HEARTBEAT_MS.store(now_ms(), Ordering::Relaxed);
        pump_messages();

        let mut restyle = false;
        let mut presentation_changed = false;
        loop {
            match rx.try_recv() {
                Ok(cfg) if cfg != config => {
                    if cfg.enabled != config.enabled {
                        retry_create_at = None;
                    }
                    presentation_changed = true;
                    restyle |= cfg.background != config.background || cfg.theme != config.theme;
                    config = cfg;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'owner,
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

        if wanted && window.is_none() && retry_create_at.is_none_or(|at| Instant::now() >= at) {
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
                    crate::overlay::refraction::set_bar_window(if config.background == crate::config::PanelBackground::Glass { 0 } else { w.hwnd.0 as isize });
                    retry_create_at = None;
                    window = Some(w);
                }
                Err(error) => {
                    // Once per attempt, not once per tick: the poll below is a
                    // second apart and this would otherwise be a line a second for
                    // as long as the edge stayed taken.
                    crate::logging::warn(&format!("[nex][bar] not shown: {error}"));
                    retry_create_at = Some(Instant::now() + Duration::from_secs(30));
                }
            }
        }

        // Never advertise an empty or unbounded shell surface as a working bar.
        if window.as_ref().is_some_and(|w| w.region_failed.get()) {
            BAR_SHOWN.store(false, Ordering::Relaxed);
            BAR_AVAILABLE.store(false, Ordering::Relaxed);
            drop(window.take());
            shown = false;
            retry_create_at = Some(Instant::now() + Duration::from_secs(2));
            crate::logging::warn("[nex][bar] clipped input surface failed; rebuilding the fallback");
        }
        if let Some(w) = window.as_mut() {
            // Page creation can take long enough for a fullscreen app to
            // arrive between the initial probe and the first reservation.
            let wanted = wanted && (shown || !crate::window_list::foreground_is_fullscreen());
            let opaque = matches!(config.background, crate::config::PanelBackground::White | crate::config::PanelBackground::Black);
            if w.opaque_popup != opaque {
                w.opaque_popup = opaque;
                if w.menu_rect.is_some() { w.apply_region(); }
            }
            let geometry_dirty = DISPLAY_DIRTY.swap(false, Ordering::AcqRel);
            let shell_dirty = reservation::take_callback();
            let position = if wanted && shown && (restyle || geometry_dirty) {
                w.apply_position()
            } else if wanted && shown && shell_dirty {
                w.reflow_edge()
            } else {
                Ok(())
            };
            if position.is_err() {
                w.release();
                shown = false;
                BAR_SHOWN.store(false, Ordering::Relaxed);
                BAR_AVAILABLE.store(false, Ordering::Relaxed);
            }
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
                } else {
                    BAR_AVAILABLE.store(false, Ordering::Relaxed);
                    if !show_failure_reported {
                        show_failure_reported = true;
                        crate::logging::warn("[nex][bar] could not show; will retry");
                    }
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
            // Glass never publishes this foreground HWND to the DXGI strip worker:
            // the monitor mirror already contains the bar. Keep that worker for other looks.
            let glass_selected = config.background == crate::config::PanelBackground::Glass;
            crate::overlay::refraction::set_bar_window(if glass_selected { 0 } else { w.hwnd.0 as isize });
            #[cfg(feature = "gpui-panel")]
            let native_foreground = w.lens_controls();
            #[cfg(not(feature = "gpui-panel"))]
            let native_foreground = None;
            w.host_lens.update(w.hwnd, native_foreground, shown && glass_selected, config.theme == crate::overlay::model::Theme::Light);
            #[cfg(feature = "gpui-panel")]
            w.drive_strip(shown, &config);
            pointer_on_strip = shown && !w.popup_only && w.pointer_on_strip();
            // Read while the pointer is on the strip - the only place a click can
            // start from - and while a popup is open, because the menu hangs below
            // the strip and choosing a row happens outside it.
            menu_open = shown && w.menu_rect.is_some();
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
            let escape_down = menu_open && w.popup_only && unsafe {
                use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
                GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000 != 0
            };
            if escape_down && !popup_escape_down { w.dismiss_popup(); }
            popup_escape_down = escape_down;
            mouse_down = pointer_down;
            if pointer_on_strip || menu_open {
                w.take_page_command();
            }
            let controls_changed = w.drain_page_command();
            #[cfg(feature = "gpui-panel")]
            let popup_changed = w.sync_popup_backdrop(shown && !w.region_failed.get(), &config);
            #[cfg(not(feature = "gpui-panel"))]
            let popup_changed = false;
            let shape = (shown && glass_selected && !w.region_failed.get())
                .then(|| w.installed_popup.get()).flatten();
            let receipt = w.host_lens.sync_popup(shape).then(|| w.menu_rect)
                .flatten().map(|p| [p.x, p.y, p.width, p.height]);
            let glass_popup_changed = w.popup_glass_rect != receipt;
            w.popup_glass_rect = receipt;
            let brightness_changed = BRIGHTNESS_DIRTY.swap(false, Ordering::Relaxed);
            let native = if glass_selected { w.host_lens.ready() } else { glass_native(&config) };
            let pane_changed = last_native != Some(native);
            match w.refresh.next(
                Instant::now(), shown, presentation_changed || pane_changed || popup_changed || glass_popup_changed,
                controls_changed || brightness_changed, STATUS_POLL,
            ) {
                refresh::Update::SampleAndPresent => {
                    w.machine = read_bar_status();
                    w.push_state(&config, native);
                }
                refresh::Update::Present => w.push_state(&config, native),
                refresh::Update::None => {}
            }
            if shown && pane_changed {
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
                w.raise_page();
                // Read back what the page actually applied. "The host sent
                // native=true" and "the page heard it" are the two halves a
                // flat strip can fail between, and only the second is visible.
                w.probe_native();
            }
        }

        // A failed or hidden strip cannot have a visible backing pane.
        crate::overlay::refraction::set_bar_glass_shown(
            shown && !window.as_ref().is_some_and(|w| w.popup_only),
        );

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
        wait_pumping(Duration::from_millis(slice));
    }
    drop(window);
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
        #[cfg(feature = "gpui-panel")]
        if native::take_wake() { break; }
        if reservation::callback_pending() { break; }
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

/// Sample once for the strip and all of its status popups.
fn read_bar_status() -> crate::status::Status {
    let mut status = crate::status::read();
    if BRIGHTNESS_REFUSED.load(Ordering::Relaxed) {
        status.brightness = None;
    }
    status
}

/// Only this presenter understands fractional CSS layout. Keep actions and the
/// legacy whole-DIP popup command on the existing shared IPC parser.
#[derive(Clone, Debug)]
enum PresenterCommand {
    Popup(region::LayoutRect),
    PopupClosed,
    Action(crate::overlay::ipc::BarAction),
}
fn presenter_command(name: &str) -> Option<PresenterCommand> {
    if let Some(raw) = name.strip_prefix("menulayout|") {
        return region::LayoutRect::parse(raw).map(PresenterCommand::Popup);
    }
    use crate::overlay::ipc::BarCommand;
    Some(match crate::overlay::ipc::parse_bar_command(name)? {
        BarCommand::Popup(rect) => PresenterCommand::Popup(region::LayoutRect {
            x: rect.x * 64, y: rect.y * 64, width: rect.width * 64, height: rect.height * 64,
        }),
        BarCommand::PopupClosed => PresenterCommand::PopupClosed,
        BarCommand::Action(action) => PresenterCommand::Action(action),
    })
}

/// Worker-owned bar window.
struct BarWindow {
    hwnd: HWND,
    #[cfg(feature = "gpui-panel")]
    strip: native::Controller,
    host_lens: host_lens::Controller,
    installed_popup: std::cell::Cell<Option<(region::BoxPx, u32)>>,
    popup_glass_rect: Option<[i32; 4]>,
    popup_only: bool,
    region_failed: std::cell::Cell<bool>,
    machine: crate::status::Status,
    refresh: refresh::Refresh,
    /// Owns this HWND's shell reservation independently of the page.
    edge: reservation::AppBarReservation,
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
    /// WebView layout units. Snap endpoints once, not position and size independently.
    menu_rect: Option<region::LayoutRect>,
    /// Translucent materials are painted by Windows, not just by WebView2.
    opaque_popup: bool,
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
    pending: std::sync::Arc<std::sync::Mutex<Vec<PresenterCommand>>>,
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

        let mut window = Self {
            hwnd,
            edge: reservation::AppBarReservation::new(hwnd),
            #[cfg(feature = "gpui-panel")]
            strip: Default::default(),
            host_lens: Default::default(),
            installed_popup: Default::default(),
            popup_glass_rect: None,
            popup_only: false,
            region_failed: Default::default(),
            machine: read_bar_status(),
            refresh: refresh::Refresh::seeded(Instant::now()),
            page: None,
            actions,
            menu_rect: None,
            opaque_popup: false,
            pending_read: std::sync::Arc::new(AtomicBool::new(false)),
            pending: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        // A browser startup failure must never reserve usable desktop space.
        window.apply_position()?;
        window.build_page(config)?;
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
        let native = config.background != crate::config::PanelBackground::Glass && glass_native(config);
        let machine = &self.machine;
        crate::logging::info(&format!(
            "[nex][bar] page seeded native={native} (live={}, opaque={})",
            crate::overlay::refraction::bar_glass_live(),
            config.background.is_opaque(),
        ));
        let init = [
            "window.__NEX_BAR_STATE__ = ",
            &serde_json::to_string(&BarPresentation::capture(config, machine, native))
                .map_err(|err| format!("encode initial bar state: {err}"))?,
            ";\n",
            // A page that never ran leaves a flat strip and says nothing. Report
            // the failure on the only channel the host can read.
            "window.addEventListener('error', function () { try { window.chrome.webview.postMessage({ t: 'barError' }); } catch (_) {} });\n",
            "try { window.chrome.webview.postMessage({ t: 'barInit' }); } catch (_) {}\n",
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
                // Actions still use the same dispatcher. Diagnostics never
                // record content from an untrusted page message.
                let body = req.body();
                match crate::overlay::ipc::parse_bar_action(body) {
                    Some(action) => dispatch_bar_action(&actions, action),
                    None => match bar_page_diagnostic(body) {
                        Some(message @ "[nex][bar] page error") => crate::logging::warn(message),
                        Some(message) => crate::logging::info(message),
                        None => {}
                    },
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
    /// Use the installed pixel region, not a separately scaled bounding box.
    /// A press in a clear corner belongs to the app below and dismisses the menu.
    fn cursor_outside_popup(&self) -> bool {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

        if self.menu_rect.is_none() {
            return false;
        }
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
        let strip_h = bar_height_px(dpi as u32);
        let in_strip = point.x >= window.left
            && point.x < window.right
            && point.y >= window.top
            && point.y < window.top + strip_h;
        // Match the actual HWND region, including its clear rounded cutouts.
        // Keep the native strip excluded from outside-dismiss even in popup-only mode.
        !in_strip && region::contains(self.hwnd, point.x - window.left, point.y - window.top) == Some(false)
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
                if let Some(command) = presenter_command(name) {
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
    fn drain_page_command(&mut self) -> bool {
        let mut refresh_status = false;
        let commands: Vec<_> = self
            .pending
            .lock()
            .map(|mut slot| std::mem::take(&mut *slot))
            .unwrap_or_default();
        for command in commands {
            match command {
                PresenterCommand::Popup(rect) => {
                    crate::logging::info(&format!(
                        "[nex][bar] popup layout {}x{} at {},{} (1/64 DIP)",
                        rect.width, rect.height, rect.x, rect.y
                    ));
                    self.menu_rect = Some(rect);
                    self.apply_region();
                }
                PresenterCommand::PopupClosed => {
                    crate::logging::info("[nex][bar] popup closed");
                    self.menu_rect = None;
                    self.apply_region();
                }
                // A volume change is not an event the runtime handles: it is the
                // machine's state moving, so it is applied here and the strip is
                // repainted from a fresh read rather than from what the page guesses the
                // new level is.
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Volume(percent)) => {
                    // No push: the page is already showing the value under the
                    // user's hand, and a full state read here (network, radios,
                    // devices, mixer) is what made the strip stutter while the
                    // slider moved. The ten-second poll corrects it.
                    crate::status::set_volume(percent);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Radio {
                    kind,
                    on,
                }) => {
                    // Switched on the worker that owns the WinRT apartment; the page is
                    // repainted from the next read, not from what it just asked for.
                    crate::logging::info(&format!("[nex][bar] radio {kind} -> {on}"));
                    crate::status::set_radio(&kind, on);
                }
                PresenterCommand::Action(
                    crate::overlay::ipc::BarAction::Brightness(percent),
                ) => {
                    // Off this thread: a monitor round trip can block for
                    // seconds, and this thread is the strip's WebView.
                    request_brightness(percent);
                }
                PresenterCommand::Action(
                    crate::overlay::ipc::BarAction::AppVolume { id, percent },
                ) => {
                    // Applied on the worker that owns the COM apartment. The page
                    // is already showing this level, so no state read here.
                    crate::status::set_app_volume(&id, percent);
                    crate::logging::info(&format!("[nex][bar] app volume {percent}%"));
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Dnd(on)) => {
                    if let Err(error) = crate::status::set_dnd(on) {
                        crate::logging::warn(&format!("[nex][bar] do not disturb: {error}"));
                    }
                    refresh_status = true;
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Mute(muted)) => {
                    // The page flips its own icon on the click; the endpoint is
                    // the worker's to change.
                    crate::status::set_muted(muted);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::MicVolume(percent)) => {
                    crate::status::set_mic_volume(percent);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::MicMute(muted)) => {
                    crate::status::set_mic_muted(muted);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::SetDevice(id)) => {
                    // Applied on the audio worker, which owns the COM apartment.
                    // The page marks the row active at once; a refusal is logged
                    // there and the next state push puts the mark back.
                    crate::status::set_default_device(&id);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::DismissNotification(id)) => {
                    crate::status::dismiss_notification(id);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::ClearNotifications) => {
                    crate::status::clear_notifications();
                }
                PresenterCommand::Action(action) => dispatch_bar_action(&self.actions, action),
            }
        }
        refresh_status
    }

    /// Push the strip's palette to the page.
    ///
    /// The script corrects the surface attribute even if the page listener has
    /// not registered yet; the status payload is only for the renderer.
    fn push_state(&self, config: &BarConfig, native: bool) {
        if let Some(page) = self.page.as_ref() {
            let machine = &self.machine;
            #[cfg(feature = "gpui-panel")]
            let popup_acrylic = self.popup_acrylic_live();
            #[cfg(not(feature = "gpui-panel"))]
            let popup_acrylic = false;
            let message = BarMessage {
                t: "barState",
                v: BarPresentation { popup_acrylic, popup_glass_rect: self.popup_glass_rect, ..BarPresentation::capture(config, machine, native) },
            };
            let Ok(json) = serde_json::to_string(&message) else {
                crate::logging::warn("[nex][bar] could not encode bar state");
                return;
            };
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

    fn apply_position(&mut self) -> Result<(), String> {
        self.edge.place(BAR_MENU_AREA_DIP)?;
        self.apply_region();
        Ok(())
    }

    fn reflow_edge(&mut self) -> Result<(), String> {
        if self.edge.reflow(BAR_MENU_AREA_DIP)? {
            self.apply_region();
        }
        Ok(())
    }

    /// Make only the strip - and the popup, while it is open - clickable.
    ///
    /// The region clips both input and paint. The page lays out its full height;
    /// the shell routes a click to whatever is under the region's
    /// complement. That is what keeps a menu from eating the title bar of the app
    /// beneath it, and it is the same mechanism that trimmed the glass pane's shadow
    /// band.
    fn apply_region(&self) -> bool {
        self.installed_popup.set(None);
        let applied = self.install_region();
        self.region_failed.set(!applied);
        applied
    }

    fn install_region(&self) -> bool {
        use windows::Win32::UI::HiDpi::GetDpiForWindow;

        let mut client = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut client) }.is_err() {
            return false;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let strip_h = bar_height_px(dpi as u32);
        let face = self.menu_rect.map(|p| region::PopupFace::from_layout(p.x, p.y, p.width, p.height, dpi as u32));
        let popup = face.map(|f| f.bounds(self.opaque_popup));
        region::geometry(client.right, client.bottom, strip_h, self.popup_only, popup)
            .is_some_and(|shape| {
                let applied = region::install_presenter(self.hwnd, shape, region::corner_px(dpi as u32),
                    face.filter(|_| self.opaque_popup));
                if !applied { return false; }
                self.installed_popup.set(region::exact_popup(popup, shape, strip_h).map(|px| (px, dpi as u32)));
                true
            })
    }

    /// Show the strip, and say whether it really is on screen.
    ///
    /// The caller uses the answer to decide whether the taskbar may be gated:
    /// a bar that failed to reserve its edge must not be treated as present.
    fn show(&mut self) -> bool {
        if self.edge.acquire(BAR_MENU_AREA_DIP).is_err() {
            self.release();
            return false;
        }
        if !self.apply_region() { self.release(); return false; }
        let visible = unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool()
        };
        if !visible {
            self.release();
        }
        visible
    }

    /// Hide and hand the reserved space back.
    ///
    /// Unregistering is the part that matters: a hidden bar that keeps its strip
    /// leaves a fullscreen app with a top edge it cannot draw on.
    fn release(&mut self) {
        self.host_lens.clear();
        self.popup_glass_rect = None;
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
        crate::overlay::refraction::set_bar_glass_shown(false);
        crate::overlay::refraction::set_bar_window(0);
        drop(self.page.take());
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

/// Accept a small fixed category, never arbitrary diagnostic text or status.
fn bar_page_diagnostic(body: &str) -> Option<&'static str> {
    #[derive(serde::Deserialize)]
    struct PageEvent<'a> {
        t: &'a str,
    }
    if body.len() > 512 {
        return None;
    }
    match serde_json::from_str::<PageEvent<'_>>(body).ok()?.t {
        "barInit" => Some("[nex][bar] page initialized"),
        "barApplied" => Some("[nex][bar] page applied state"),
        "barError" => Some("[nex][bar] page error"),
        _ => None,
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
        HTCLIENT, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, SetCursor, WM_MOUSEACTIVATE,
        WM_NCHITTEST, WM_SETCURSOR,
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
    use super::{
        bar_colour, bar_height_px, bar_page_diagnostic, bar_rect, bar_should_show, classify,
        dispatch_bar_action, BarConfig, ScreenOwner,
        BAR_HEIGHT_DIP,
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
    fn appbar_diagnostics_return_only_fixed_labels() {
        assert_eq!(
            bar_page_diagnostic(r#"{"t":"barInit","state":{"ssid":"fixture wifi","notifications":[{"body":"fixture note"}]}}"#),
            Some("[nex][bar] page initialized")
        );
        assert_eq!(
            bar_page_diagnostic(r#"{"t":"barApplied","native":"true","material":"fixture"}"#),
            Some("[nex][bar] page applied state")
        );
        assert_eq!(
            bar_page_diagnostic(r#"{"t":"barError","m":"fixture path or message"}"#),
            Some("[nex][bar] page error")
        );
        assert_eq!(bar_page_diagnostic(r#"{"t":"fixture event"}"#), None);
        assert_eq!(bar_page_diagnostic("not json"), None);
        let oversized = format!(r#"{{"t":"barError","m":"{}"}}"#, "x".repeat(512));
        assert_eq!(bar_page_diagnostic(&oversized), None);
    }

    #[test]
    fn appbar_diagnostics_do_not_consume_actions() {
        let body = r#"{"t":"barAction","action":"settings"}"#;
        assert_eq!(bar_page_diagnostic(body), None);
        let action = crate::overlay::ipc::parse_bar_action(body).expect("settings action");
        let (tx, rx) = crossbeam_channel::unbounded();
        dispatch_bar_action(&tx, action);
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::overlay::model::OverlayEvent::OpenSettings)
        ));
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
}
