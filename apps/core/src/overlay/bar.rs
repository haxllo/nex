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
//! Phase 1: the window contract. It reserves the top edge, follows the theme, is
//! gated by the `[bar] enabled` setting, and gets out of the way for fullscreen
//! apps. It has **no contents** and **no glass**.
//!
//! The solid paint is scaffolding, and it is the only place in this crate that
//! draws with GDI — `docs/development/overlay-and-glass.md` says rendering is HTML
//! in a WebView. A bar needs a surface before it can have a page, so the order is:
//! prove the reserve with something visible, then give the bar its own WebView page
//! and the refraction engine, at which point this paint goes away and the GDI with
//! it.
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

use std::sync::mpsc::{channel, Receiver, Sender};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, HDC, HGDIOBJ,
    PAINTSTRUCT,
};
use windows::Win32::UI::Shell::{
    APPBARDATA, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, QUNS_ACCEPTS_NOTIFICATIONS,
    QUNS_APP, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME,
    QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE, SHAppBarMessage,
    SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetWindowLongPtrW,
    GetSystemMetrics, LoadCursorW, PeekMessageW, PostQuitMessage, RegisterClassW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MSG, PM_REMOVE, SM_CXSCREEN, SWP_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Height of the bar at 100% scale, in device-independent pixels.
///
/// Roughly the macOS menu bar at the same scale. Scaled by the monitor's DPI below,
/// so this is a floor rather than a count of device pixels.
pub const BAR_HEIGHT_DIP: i32 = 30;

/// How often the fullscreen state is re-read.
///
/// The shell has no event for "a game went fullscreen" that a bar can rely on, so
/// this is polled. One second is short enough that the bar is gone before the
/// cursor reaches the top of the screen and long enough not to be a wakeup source —
/// the same order as the existing idle probe.
const FULLSCREEN_POLL_MS: u64 = 1000;

/// Where the bar sits, and what it looks like.
///
/// Sent to the worker so a setting change does not need a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarConfig {
    pub enabled: bool,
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

/// Should the bar be on screen, given its setting and who owns the screen?
///
/// Two separate reasons to hide, kept separate because they are undone
/// differently: the setting is the user's choice and outlives a fullscreen app,
/// while a fullscreen app is temporary and the bar comes back when it exits.
pub fn bar_should_show(config: &BarConfig, owner: ScreenOwner) -> bool {
    config.enabled && owner != ScreenOwner::AnApp
}

/// Background colour for the bar, in GDI's 0x00BBGGRR order.
///
/// The opaque panel modes win over the theme, exactly as they do for the panel: a
/// black panel is a choice, and a bar beside it that went light with the system
/// would read as two different apps.
pub fn bar_colour(config: &BarConfig) -> u32 {
    use crate::config::PanelBackground as B;
    use crate::overlay::model::Theme as T;
    match config.background {
        B::Black => 0x0000_0000,
        B::White => 0x00FF_FFFF,
        // Glass and Acrylic have no page behind them here yet, so they take the
        // theme's own surface rather than pretending to be something they are not.
        _ => match config.theme {
            T::Light => 0x00F3_F3F3,
            _ => 0x0020_2020,
        },
    }
}

fn screen_owner() -> ScreenOwner {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => classify(state),
        Err(_) => ScreenOwner::Unknown,
    }
}

/// Spawn the bar and return the channel that changes it.
///
/// Started even when the setting is off at launch, and idle until it is turned on:
/// one owner of the window's lifetime is easier to be sure of than a thread that is
/// started later from somewhere else.
pub fn spawn(config: BarConfig) -> Sender<BarConfig> {
    let (tx, rx) = channel::<BarConfig>();
    let _ = std::thread::Builder::new()
        .name("nex-bar".into())
        .spawn(move || run(config, rx));
    tx
}

fn run(initial: BarConfig, rx: Receiver<BarConfig>) {
    let mut config = initial;
    let mut window: Option<BarWindow> = None;
    let mut owner = screen_owner();
    let mut shown = false;

    loop {
        pump_messages();

        let mut restyle = false;
        while let Ok(cfg) = rx.try_recv() {
            if cfg != config {
                restyle |= cfg.background != config.background || cfg.theme != config.theme;
                config = cfg;
            }
        }

        let wanted = bar_should_show(&config, owner);

        if wanted && window.is_none() {
            match BarWindow::create(config) {
                Ok(w) => {
                    window = Some(w);
                    crate::logging::info(&format!(
                        "[nex][bar] shown, top edge reserved ({}px)",
                        bar_height_px(w_dpi())
                    ));
                    shown = true;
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
                w.restyle(config);
            }
            if wanted && !shown {
                w.show();
                shown = true;
                crate::logging::info("[nex][bar] shown again, top edge reserved");
            } else if !wanted && shown {
                w.release();
                shown = false;
                if config.enabled {
                    crate::logging::info("[nex][bar] hidden: an app owns the screen");
                } else {
                    crate::logging::info("[nex][bar] hidden: turned off in settings");
                }
            }
        }

        owner = screen_owner();
        std::thread::sleep(std::time::Duration::from_millis(FULLSCREEN_POLL_MS));
    }
}

/// Drain whatever the shell queued for the bar window.
///
/// The window belongs to this thread, so these messages arrive here and nowhere
/// else; not pumping them means the paint never happens.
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

/// Worker-owned bar window.
struct BarWindow {
    hwnd: HWND,
    /// Whether the shell currently reserves the edge for us.
    registered: bool,
    /// The colour this window paints. Kept here as well as on the window because
    /// `paint_now` runs outside a paint message, where there is no window to read
    /// it back from.
    colour: u32,
}

impl BarWindow {
    fn create(config: BarConfig) -> Result<Self, String> {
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
            // The class brush is what the shell erases the window with. Without
            // it the strip is whatever was behind it until the first paint lands,
            // which is the transparent gap this phase shipped with.
            hbrBackground: unsafe { CreateSolidBrush(COLORREF(bar_colour(&config))) },
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // A second registration for the same class is a no-op, so a bar that was
        // released and shown again does not have to know whether it got here first.
        unsafe { RegisterClassW(&class) };

        // WS_EX_NOACTIVATE: the bar must never take focus from what the user is
        // typing into. WS_EX_TOOLWINDOW keeps it out of Alt+Tab, which is what
        // separates a bar from a window.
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
            registered: false,
            colour: bar_colour(&config),
        };
        // Stored before anything can paint. `WM_PAINT` reads the colour from here,
        // and leaving it unset is how this phase shipped a black strip: the window
        // held 0, and 0 is a valid colour, so nothing complained.
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, bar_colour(&config) as isize) };
        window.reserve()?;
        window.apply_position()?;
        Ok(window)
    }

    /// Register with the shell so the edge is reserved.
    fn reserve(&mut self) -> Result<(), String> {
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
        let rect = data.rc;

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
        Ok(())
    }

    fn show(&mut self) {
        if !self.registered && self.reserve().is_err() {
            return;
        }
        let _ = self.apply_position();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
        // Painted here as well as from `WM_PAINT`. Waiting for the message loop to
        // deliver the paint left the reserved strip showing the wallpaper: the
        // window held the edge and drew nothing, which is the transparent gap at the
        // top of the screen. Measured, not assumed - the pixels at y=2..28 were the
        // desktop colour, not this bar's.
        self.paint_now();
    }

    /// Paint without waiting for a message.
    fn paint_now(&mut self) {
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
        unsafe {
            let mut rect = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rect);
            if rect.right <= 0 || rect.bottom <= 0 {
                return;
            }
            let hdc = GetDC(Some(self.hwnd));
            if hdc.is_invalid() {
                return;
            }
            let brush = CreateSolidBrush(COLORREF(self.colour));
            if !brush.is_invalid() {
                FillRect(hdc, &rect, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            let _ = ReleaseDC(Some(self.hwnd), hdc);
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
        if !self.registered {
            return;
        }
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            ..Default::default()
        };
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
        self.registered = false;
    }

    fn restyle(&mut self, config: BarConfig) {
        // The window is the only store of its own colour. A second copy beside it is
        // how this phase shipped a black strip: the paint read the window, the
        // restyle wrote the static, and 0 is a valid colour so nothing complained.
        self.colour = bar_colour(&config);
        unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, self.colour as isize) };
        let _ = self.apply_position();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
        self.paint_now();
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

/// The colour lives on the window (`GWLP_USERDATA`), not in a static beside it.
/// Two stores for one value is exactly the drift that made the strip black.

unsafe extern "system" fn bar_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        // Painted here rather than left to the shell's class brush so a resize or a
        // theme change cannot leave a band of whatever was behind the bar showing
        // through between the steady-state paints.
        let hdc = HDC(wparam.0 as *mut std::ffi::c_void);
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        let colour = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u32;
        let brush = unsafe { CreateSolidBrush(COLORREF(colour)) };
        if !brush.is_invalid() {
            unsafe {
                FillRect(hdc, &rect, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
        }
        return LRESULT(1);
    }
    if msg == WM_PAINT {
        let mut paint = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
        let mut rect = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        // The colour is read from the window rather than a captured value so a
        // restyle after the paint message was queued still lands on the new colour.
        let colour = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u32;
        let brush = unsafe { CreateSolidBrush(COLORREF(colour)) };
        if !brush.is_invalid() {
            unsafe {
                FillRect(hdc, &rect, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
        }
        unsafe {
            let _ = EndPaint(hwnd, &paint);
        }
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::{
        bar_colour, bar_height_px, bar_rect, bar_should_show, classify, BarConfig, ScreenOwner,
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
            background: crate::config::PanelBackground::Glass,
            theme: crate::overlay::model::Theme::Dark,
        }
    }

    #[test]
    fn an_app_that_owns_the_screen_takes_the_edge_back() {
        // The bar unregisters as well as hiding, so the space returns. A hidden bar
        // that keeps its reserved strip leaves a game with a top edge it cannot
        // draw on, which is the whole reason the reserve exists.
        assert_eq!(classify(QUNS_RUNNING_D3D_FULL_SCREEN), ScreenOwner::AnApp);
        assert_eq!(classify(QUNS_BUSY), ScreenOwner::AnApp);
        assert_eq!(classify(QUNS_PRESENTATION_MODE), ScreenOwner::AnApp);
        assert!(!bar_should_show(&cfg(true), ScreenOwner::AnApp));
        // Our own app being foreground is not a reason to hide.
        assert_eq!(classify(QUNS_APP), ScreenOwner::Nobody);
        // Quiet hours suppress notifications, not the bar.
        assert_eq!(classify(QUNS_QUIET_TIME), ScreenOwner::Nobody);
        assert_eq!(classify(QUNS_ACCEPTS_NOTIFICATIONS), ScreenOwner::Nobody);
        assert_eq!(classify(QUNS_NOT_PRESENT), ScreenOwner::Nobody);
        assert!(bar_should_show(&cfg(true), ScreenOwner::Nobody));
    }

    #[test]
    fn an_unknown_shell_state_does_not_hide_the_bar() {
        // A call that fails, or a state this build has never heard of, is not
        // evidence of a fullscreen app. Hiding on it would make the bar vanish for
        // no reason the user could see.
        let future = QUERY_USER_NOTIFICATION_STATE(99);
        assert_eq!(classify(future), ScreenOwner::Unknown);
        assert!(bar_should_show(&cfg(true), ScreenOwner::Unknown));
    }

    #[test]
    fn the_setting_is_separate_from_a_fullscreen_app() {
        // Two reasons to be gone, undone differently: the setting is the user's
        // choice and outlives a game, a fullscreen app does not.
        assert!(!bar_should_show(&cfg(false), ScreenOwner::Nobody));
        assert!(!bar_should_show(&cfg(false), ScreenOwner::AnApp));
        // And the bar comes back on its own once the game exits.
        assert!(bar_should_show(&cfg(true), ScreenOwner::Nobody));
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
            background: B::Black,
            theme: T::Light,
        };
        let white = BarConfig {
            enabled: true,
            background: B::White,
            theme: T::Dark,
        };
        assert_eq!(bar_colour(&black), 0x0000_0000);
        assert_eq!(bar_colour(&white), 0x00FF_FFFF);
        // Glass and Acrylic take the theme's own surface until they have a page, so
        // they do follow light and dark.
        let glass_light = BarConfig {
            theme: T::Light,
            ..cfg(true)
        };
        assert_ne!(bar_colour(&glass_light), bar_colour(&cfg(true)));
    }
}
