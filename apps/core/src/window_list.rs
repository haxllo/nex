//! The running application windows a dock lists.
//!
//! One group per executable, one row per window. This is the model; the dock
//! page draws it, and the actions at the bottom are what a click can do.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindow,
    GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

pub use crate::dock_snapshot::{DockGroup, DockTarget, DockWindow, WindowState};
use std::sync::Arc;

/// One top-level window, before grouping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawWindow {
    pub target: DockTarget,
    pub process: String,
    pub title: String,
    pub active: bool,
    pub state: WindowState,
}

/// The running windows, grouped by executable, in z-order.
pub fn running(icon: &dyn Fn(&str) -> Option<Arc<str>>) -> Vec<DockGroup> {
    group(enumerate(), icon)
}

/// Group the raw windows. Pure, so the grouping rules are testable off Windows.
pub fn group(raw: Vec<RawWindow>, icon: &dyn Fn(&str) -> Option<Arc<str>>) -> Vec<DockGroup> {
    let mut groups: Vec<DockGroup> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for window in raw {
        let slot = match index.get(&window.process) {
            Some(&slot) => slot,
            None => {
                let app = std::path::Path::new(&window.process)
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
                    .filter(|stem| !stem.is_empty())
                    .unwrap_or_else(|| "App".to_string());
                let slot = groups.len();
                index.insert(window.process.clone(), slot);
                groups.push(DockGroup {
                    path: window.process.clone(),
                    app,
                    icon: icon(&window.process),
                    artwork: None,
                    artwork_light: None,
                    windows: Vec::new(),
                });
                slot
            }
        };
        groups[slot].windows.push(DockWindow {
            target: window.target,
            title: window.title,
            active: window.active,
            state: window.state,
        });
    }
    groups
}

/// Collect visible, unowned, titled top-level windows.
fn enumerate() -> Vec<RawWindow> {
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
        // SAFETY: the pointer is the Vec handed to EnumWindows below and lives
        // for the whole call.
        let out = unsafe { &mut *(param.0 as *mut Vec<RawWindow>) };
        // A failing per-window read skips that window, never the walk.
        if let Some(window) = unsafe { read_window(hwnd, process_path) } {
            out.push(window);
        }
        true.into()
    }

    let mut out = Vec::new();
    // SAFETY: `visit` has the callback signature and `out` outlives the walk.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Read one window, if it is something a dock should show.
///
/// Unowned, visible, titled, not a tool window: the same rule the shell uses
/// for "this is a task". The process id is skipped when it is ours, so the dock
/// never lists the bar or its own popups.
unsafe fn read_window(hwnd: HWND, path_for: fn(u32) -> Option<String>) -> Option<RawWindow> {
    if !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return None;
    }
    // Cloaked is the shell's way of hiding a window without SW_HIDE: UWP apps,
    // the input host (TextInputHost/Windows Input Experience), and windows on
    // another virtual desktop all report visible while DWM never composes
    // them. A dock should not list what the user cannot see.
    let mut cloaked = 0u32;
    if unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && cloaked != 0
    {
        return None;
    }
    if unsafe { GetWindowTextLengthW(hwnd) } == 0 {
        return None;
    }
    if unsafe { GetWindow(hwnd, GW_OWNER) }
        .map(|owner| !owner.0.is_null())
        .unwrap_or(false)
    {
        return None;
    }
    let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    if style & WS_EX_TOOLWINDOW.0 != 0 && style & WS_EX_APPWINDOW.0 == 0 {
        return None;
    }
    let mut pid = 0u32;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if thread == 0 || pid == 0 || pid == std::process::id() {
        return None;
    }
    // Explorer's desktop and taskbars are titled top-level windows too; they
    // are the shell, not an app the user would switch to.
    let mut class = [0u16; 128];
    let class_len = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    let class = String::from_utf16_lossy(&class[..class_len]);
    if shell_class(&class) {
        return None;
    }
    let process = path_for(pid)?;
    let length = unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize;
    let mut title = vec![0u16; length + 1];
    let written = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
    let title = String::from_utf16_lossy(&title[..written]);
    if title.trim().is_empty() {
        return None;
    }
    Some(RawWindow {
        target: DockTarget {
            hwnd: hwnd.0 as isize,
            pid,
            thread,
            generation: 0,
        },
        process,
        title,
        active: unsafe { GetForegroundWindow() } == hwnd,
        state: window_state(hwnd),
    })
}

fn window_state(hwnd: HWND) -> WindowState {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, WS_DISABLED, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZE, WS_MINIMIZEBOX,
    };
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    // A modal dialog can disable its owner without removing its caption buttons.
    if style & WS_DISABLED.0 != 0 {
        return WindowState::default();
    }
    WindowState {
        minimized: style & WS_MINIMIZE.0 != 0,
        maximized: style & WS_MAXIMIZE.0 != 0,
        can_maximize: style & WS_MAXIMIZEBOX.0 != 0,
        can_minimize: style & WS_MINIMIZEBOX.0 != 0,
    }
}

/// Does this window rect cover the whole monitor?
fn covers_monitor(rect: RECT, monitor: RECT) -> bool {
    rect.left <= monitor.left
        && rect.top <= monitor.top
        && rect.right >= monitor.right
        && rect.bottom >= monitor.bottom
}

/// The last foreground window that was not Nex's own.
static LAST_FOREIGN_FOREGROUND: AtomicIsize = AtomicIsize::new(0);

/// Is the foreground window a fullscreen app, ignoring Nex's own windows?
///
/// When the launcher or bar takes the foreground, the fullscreen app behind it
/// has not gone anywhere. Remembering the last foreign window keeps the answer
/// true through a launcher session instead of flapping every time focus moves
/// between the app and our own window.
pub fn foreground_is_fullscreen() -> bool {
    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.0.is_null() {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(foreground, Some(&mut pid)) };
        let mut class = [0u16; 128];
        let class_len = unsafe { GetClassNameW(foreground, &mut class) }.max(0) as usize;
        let class = String::from_utf16_lossy(&class[..class_len]);
        if shell_class(&class) {
            // The desktop is monitor-sized and frameless, so the geometry test
            // would call it a fullscreen app. Clicking it means "back to the
            // desktop", not "a game took the screen".
            LAST_FOREIGN_FOREGROUND.store(0, Ordering::Relaxed);
        } else if pid != 0 && pid != std::process::id() {
            LAST_FOREIGN_FOREGROUND.store(foreground.0 as isize, Ordering::Relaxed);
        }
    }
    let remembered = LAST_FOREIGN_FOREGROUND.load(Ordering::Relaxed);
    if remembered == 0 {
        return false;
    }
    let window = HWND(remembered as *mut _);
    if !unsafe { IsWindow(Some(window)).as_bool() } {
        LAST_FOREIGN_FOREGROUND.store(0, Ordering::Relaxed);
        return false;
    }
    window_is_fullscreen(window)
}

/// The executable name of the foreground application (the last foreign
/// foreground while one of Nex's own windows is active).
pub fn foreground_app_name() -> Option<String> {
    unsafe {
        let foreground = GetForegroundWindow();
        let mut hwnd = foreground;
        let mut pid = 0u32;
        if !hwnd.0.is_null() {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 || pid == std::process::id() {
            let remembered = LAST_FOREIGN_FOREGROUND.load(Ordering::Relaxed);
            if remembered == 0 {
                return None;
            }
            hwnd = HWND(remembered as *mut _);
            if !IsWindow(Some(hwnd)).as_bool() {
                LAST_FOREIGN_FOREGROUND.store(0, Ordering::Relaxed);
                return None;
            }
        } else {
            let mut class = [0u16; 128];
            let len = GetClassNameW(hwnd, &mut class).max(0) as usize;
            let class = String::from_utf16_lossy(&class[..len]);
            if shell_class(&class) {
                LAST_FOREIGN_FOREGROUND.store(0, Ordering::Relaxed);
                return None;
            }
            LAST_FOREIGN_FOREGROUND.store(hwnd.0 as isize, Ordering::Relaxed);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let path = process_path(pid)?;
        let stem = std::path::Path::new(&path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .filter(|stem| !stem.is_empty())?;
        Some(stem)
    }
}

/// A custom title bar can retain a maximized window's caption and sizing
/// frame but omit WS_SYSMENU (so it lacks the full WS_OVERLAPPEDWINDOW mask).
/// During a tray restore it may momentarily cover even the reserved edge.
/// Do not let that observation remove the very edge it should maximize to.
/// A true borderless F11 window can also keep WS_MAXIMIZE, but drops the
/// frame. Geometry alone cannot distinguish it from an unframed restore.
fn fullscreen_candidate(style: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WS_CAPTION, WS_MAXIMIZE, WS_MINIMIZE, WS_OVERLAPPEDWINDOW, WS_THICKFRAME, WS_VISIBLE,
    };
    let maximized_frame = style & WS_MAXIMIZE != 0
        && (style & WS_CAPTION == WS_CAPTION || style & WS_THICKFRAME != 0);
    style & (WS_VISIBLE | WS_MINIMIZE) == WS_VISIBLE
        && style & WS_OVERLAPPEDWINDOW != WS_OVERLAPPEDWINDOW
        && !maximized_frame
}

fn window_is_fullscreen(hwnd: HWND) -> bool {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowRect};

    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    if !fullscreen_candidate(style) {
        return false;
    }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return false;
    }
    covers_monitor(rect, info.rcMonitor)
}

/// Window classes that are the shell rather than an application.
fn shell_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
    )
}

/// Process paths, keyed by pid, with the time they were read.
///
/// A pid's executable does not change while it lives; the TTL bounds the one
/// case that lies - Windows reusing a pid after the process exits. Without
/// this, every scan opened every process again, which is the bulk of the work
/// on a machine with many windows.
static PROCESS_PATHS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<u32, (String, std::time::Instant)>>,
> = std::sync::OnceLock::new();
const PROCESS_PATH_TTL: std::time::Duration = std::time::Duration::from_secs(10);

/// The executable behind a process, cached for a short while.
fn process_path(pid: u32) -> Option<String> {
    let cache =
        PROCESS_PATHS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Ok(slot) = cache.lock() {
        if let Some((path, at)) = slot.get(&pid) {
            if at.elapsed() < PROCESS_PATH_TTL {
                return Some(path.clone());
            }
        }
    }
    let path = query_process_path(pid)?;
    if let Ok(mut slot) = cache.lock() {
        // Drop expired rows while we are here: the map is one entry per live
        // process, and a long session would otherwise keep dead pids forever.
        slot.retain(|_, (_, at)| at.elapsed() < PROCESS_PATH_TTL);
        slot.insert(pid, (path.clone(), std::time::Instant::now()));
    }
    Some(path)
}

/// Read one process's executable path.
fn query_process_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed below; the buffer and its length describe
    // the same array and the call writes at most that many units.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 512];
        let mut len = buffer.len() as u32;
        let queried = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        queried.ok()?;
        let path = String::from_utf16_lossy(&buffer[..len as usize]);
        if path.is_empty() { None } else { Some(path) }
    }
}

/// Recheck the live window and executable on the input-owning UI thread.
pub(crate) fn apply_dock_action(
    snapshot: &crate::dock_snapshot::DockSnapshot,
    target: DockTarget,
    action: crate::dock_snapshot::DockAction,
) {
    use crate::dock_snapshot::DockAction;
    if !snapshot.matches_live(target, || {
        // Bypass the scan's PID-path cache at the action boundary. A window
        // could have disappeared since enumeration, moved desktops, or been
        // replaced by another process.
        let hwnd = HWND(target.hwnd as _);
        let live = unsafe { read_window(hwnd, query_process_path) }?;
        // Path/title reads happen after the first owner query; check it again
        // immediately before handing the target to the Win32 action.
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        (pid == live.target.pid && thread == live.target.thread)
            .then_some((live.target, live.process))
    }) {
        return;
    }
    match action {
        DockAction::Activate => activate(target.hwnd),
        DockAction::Minimize => minimize(target.hwnd),
        DockAction::Restore | DockAction::Maximize => {
            use windows::Win32::UI::WindowsAndMessaging::{
                SW_MAXIMIZE, SW_RESTORE, ShowWindowAsync,
            };
            let hwnd = HWND(target.hwnd as _);
            if window_state(hwnd).allows(action) {
                let command = if action == DockAction::Restore {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                let _ = unsafe { ShowWindowAsync(hwnd, command) };
            }
        }
        DockAction::Close => close(target.hwnd),
    }
}

/// Bring a window forward, restoring it if it was minimised.
fn activate(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

    let window = HWND(hwnd as *mut _);
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        if SetForegroundWindow(window).as_bool() {
            return;
        }
        // A dock click receives an input event, which grants foreground
        // rights; finishing an Alt+Tab cycle in the keyboard hook does not,
        // so Windows refused the switch and the preview went nowhere. Share
        // the foreground thread's input queue for one retry, the same trick
        // overlay force_foreground uses. An elevated foreground thread still
        // refuses the attach (UIPI); the helper's AllowSetForegroundWindow
        // grant remains the path for those.
        let foreground = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let foreground_thread = (!foreground.0.is_null())
            .then(|| GetWindowThreadProcessId(foreground, None))
            .unwrap_or(0);
        let attached = foreground_thread != 0
            && foreground_thread != current
            && AttachThreadInput(current, foreground_thread, 1) != 0;
        let _ = BringWindowToTop(window);
        let brought = SetForegroundWindow(window).as_bool() || GetForegroundWindow() == window;
        if attached {
            AttachThreadInput(current, foreground_thread, 0);
        }
        if !brought {
            crate::logging::warn("[nex][dock] could not bring the window forward");
        }
    }
}

/// Minimise a window.
fn minimize(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, ShowWindow};

    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), SW_MINIMIZE);
    }
}

/// Ask a window to close.
fn close(hwnd: isize) {
    use windows::Win32::Foundation::{LPARAM as MsgParam, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

    if let Err(error) =
        unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), MsgParam(0)) }
    {
        crate::logging::warn(&format!("[nex][dock] close failed: {error:?}"));
    }
}

#[cfg(test)]
mod tests {
    use super::{DockTarget, RawWindow, group};

    fn raw(hwnd: isize, process: &str, title: &str, active: bool) -> RawWindow {
        RawWindow {
            target: DockTarget {
                hwnd,
                pid: 10,
                thread: 20,
                generation: 0,
            },
            process: process.to_string(),
            title: title.to_string(),
            active,
            state: Default::default(),
        }
    }

    #[test]
    fn groups_by_executable_and_keeps_z_order() {
        let rows = vec![
            raw(1, r"C:\Apps\Chrome\chrome.exe", "A", true),
            raw(2, r"C:\Apps\Notepad\notepad.exe", "B", false),
            raw(3, r"C:\Apps\Chrome\chrome.exe", "C", false),
        ];
        let groups = group(rows, &|_| Some("data:image/png;base64,x".into()));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].app, "chrome");
        assert_eq!(groups[0].windows.len(), 2);
        assert!(groups[0].windows[0].active);
        assert_eq!(groups[1].app, "notepad");
    }

    #[test]
    fn maximized_custom_frame_is_not_fullscreen_even_if_the_rect_fills_the_monitor() {
        use super::fullscreen_candidate;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let maximized = WS_VISIBLE | WS_MAXIMIZE;
        let custom = maximized | WS_CAPTION | WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX;
        assert_ne!(custom & WS_OVERLAPPEDWINDOW, WS_OVERLAPPEDWINDOW);
        assert!(!fullscreen_candidate(custom));
        assert!(!fullscreen_candidate(maximized | WS_THICKFRAME));
        assert!(!fullscreen_candidate(maximized | WS_CAPTION));
        assert!(!fullscreen_candidate(WS_VISIBLE | WS_OVERLAPPEDWINDOW));
        // F11 may keep WS_MAXIMIZE, or even retain the min/max buttons.
        assert!(fullscreen_candidate(maximized | WS_POPUP));
        assert!(fullscreen_candidate(custom & !(WS_CAPTION | WS_THICKFRAME)));
        assert!(fullscreen_candidate(WS_VISIBLE | WS_POPUP));
        // An earlier foreign foreground HWND can still exist in the tray.
        assert!(!fullscreen_candidate(WS_POPUP));
        assert!(!fullscreen_candidate(WS_POPUP | WS_VISIBLE | WS_MINIMIZE));
    }

    #[test]
    fn a_fullscreen_rect_covers_its_monitor() {
        use super::covers_monitor;
        use windows::Win32::Foundation::RECT;

        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!(covers_monitor(monitor, monitor));
        // A borderless window can hang a few pixels past the monitor.
        assert!(covers_monitor(
            RECT {
                left: -8,
                top: -8,
                right: 1928,
                bottom: 1088,
            },
            monitor
        ));
        // A window that stops at a work area is not fullscreen.
        assert!(!covers_monitor(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            monitor
        ));
    }

    #[test]
    fn shell_surfaces_are_not_apps() {
        use super::shell_class;
        assert!(shell_class("Progman"));
        assert!(shell_class("Shell_TrayWnd"));
        assert!(!shell_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn a_group_without_an_icon_still_exists() {
        let groups = group(vec![raw(1, r"C:\Apps\X\x.exe", "X", false)], &|_| None);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].icon, None);
    }
}
