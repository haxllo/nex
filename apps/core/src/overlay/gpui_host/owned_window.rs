//! Operations here run only on the GPUI owner thread. Win32 dispatches DPI
//! changes synchronously during SetWindowPos; never hold a RefCell borrow
//! across that call, and let the GPUI window proc see the original message.
use super::owned_geometry::{self as geometry, Rect};
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            GetCursorPos, HWND_TOPMOST, PostMessageW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
            WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_SETTINGCHANGE,
        },
    },
};

const RELAYOUT: u32 = WM_APP + 0x3a1;
#[derive(Clone, Copy)]
struct Session {
    hwnd: isize,
    monitor: isize,
    desired: f64,
    applied: Option<Rect>,
}
thread_local! { static ACTIVE: Cell<Option<Session>> = const { Cell::new(None) }; }

unsafe extern "system" fn geometry_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == RELAYOUT {
        if let Some(s) = ACTIVE.get().filter(|s| s.hwnd == hwnd as isize) {
            apply(s, false);
        }
        return 0;
    }
    let result = unsafe { DefSubclassProc(hwnd, msg, w, l) };
    if matches!(msg, WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE)
        && let Some(mut s) = ACTIVE.get()
    {
        s.applied = None;
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(hwnd, RELAYOUT, 0, 0) };
    }
    result
}

pub(super) fn install(hwnd: isize) -> bool {
    unsafe { SetWindowSubclass(hwnd as _, Some(geometry_proc), 0x357, 0) != 0 }
}
pub(super) fn hide() {
    ACTIVE.set(None);
}

pub(super) fn show(hwnd: isize, desired: f64) -> bool {
    let mut cursor = POINT::default();
    let monitor = unsafe {
        if GetCursorPos(&mut cursor) != 0 {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST)
        }
    };
    let session = Session {
        hwnd,
        monitor: monitor as isize,
        desired,
        applied: None,
    };
    apply(session, true)
}

// Called by render only when visible. Post instead of moving an HWND while
// GPUI is laying out an element. Several updates collapse to the latest size.
pub(super) fn request_height(desired: f64) {
    if let Some(mut s) = ACTIVE.get()
        && s.desired != desired
    {
        s.desired = desired;
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
    }
}

fn apply(mut s: Session, reveal: bool) -> bool {
    let hwnd = s.hwnd as HWND;
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(s.monitor as _, &mut info) == 0 {
            s.monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) as isize;
            if GetMonitorInfoW(s.monitor as _, &mut info) == 0 {
                return false;
            }
        }
        let mut x = 0;
        let mut y = 0;
        let dpi =
            if GetDpiForMonitor(s.monitor as _, MDT_EFFECTIVE_DPI, &mut x, &mut y) >= 0 && x != 0 {
                x
            } else {
                GetDpiForWindow(hwnd).max(96)
            };
        let w = info.rcWork;
        let Some(rect) = geometry::placement(
            Rect {
                left: w.left,
                top: w.top,
                width: w.right.saturating_sub(w.left),
                height: w.bottom.saturating_sub(w.top),
            },
            dpi,
            s.desired,
        ) else {
            return false;
        };
        if !reveal && s.applied == Some(rect) {
            return true;
        }
        s.applied = Some(rect);
        ACTIVE.set(Some(s));
        let ok = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            rect.left,
            rect.top,
            rect.width,
            rect.height,
            SWP_NOACTIVATE | if reveal { SWP_SHOWWINDOW } else { 0 },
        ) != 0;
        if !ok {
            // A temporary resize failure must not break this open session's
            // future DPI/content updates. Failed initial placement falls back.
            s.applied = None;
            ACTIVE.set((!reveal).then_some(s));
        }
        ok
    }
}
