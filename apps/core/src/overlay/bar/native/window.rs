//! A disposable, non-activating renderer. Only the original BarWindow reserves space.
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::ClientToScreen,
    },
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Band {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dpi: u32,
}

pub(super) fn from_host(hwnd: HWND) -> Option<Band> {
    unsafe {
        let mut r = RECT::default();
        let mut p = POINT::default();
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 || ClientToScreen(hwnd, &mut p) == 0 || GetClientRect(hwnd, &mut r) == 0 {
            return None;
        }
        let b = Band {
            x: p.x,
            y: p.y,
            w: r.right,
            h: super::super::bar_height_px(dpi),
            dpi,
        };
        // Rather than overlap status and search on unusually narrow work areas,
        // keep the fully responsive fallback there.
        (b.w >= (680_i64 * dpi as i64 / 96) as i32 && r.bottom >= b.h).then_some(b)
    }
}

const PROP: &[u16] = &[78, 101, 120, 66, 97, 114, 71, 101, 110, 0]; // NexBarGen
unsafe extern "system" fn no_activate(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return HTCLIENT as isize;
    }
    if msg == WM_MOUSEACTIVATE {
        MA_NOACTIVATE as isize
    } else {
        if msg == WM_NCDESTROY {
            unsafe {
                RemovePropW(hwnd, PROP.as_ptr());
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, w, l) }
    }
}
pub(super) fn owned(hwnd: isize, token: usize) -> bool {
    hwnd != 0 && unsafe { GetPropW(hwnd as _, PROP.as_ptr()) as usize == token }
}
pub(super) fn cloak(hwnd: isize, on: bool) -> bool {
    let value = i32::from(on);
    unsafe { DwmSetWindowAttribute(hwnd as _, DWMWA_CLOAK as _, &value as *const _ as _, 4) >= 0 }
}
pub(super) fn prepare(hwnd: isize, token: usize, b: Band) -> bool {
    unsafe {
        let h = hwnd as HWND;
        if SetPropW(h, PROP.as_ptr(), token as _) == 0 || !cloak(hwnd, true) {
            return false;
        }
        SetWindowLongPtrW(
            h,
            GWL_STYLE,
            (WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS) as isize,
        );
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(
            h,
            GWL_EXSTYLE,
            (ex & !(WS_EX_APPWINDOW as isize)) | ((WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize),
        );
        let actual_ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        if actual_ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize
            != (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize
            || actual_ex & WS_EX_APPWINDOW as isize != 0
        {
            return false;
        }
        if SetWindowSubclass(h, Some(no_activate), 0x4e4252, 0) == 0 {
            return false;
        }
        SetWindowPos(
            h,
            HWND_TOPMOST,
            b.x,
            b.y,
            b.w,
            b.h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        ) != 0
            && placed(hwnd, b)
    }
}
pub(super) fn placed(hwnd: isize, b: Band) -> bool {
    unsafe {
        let h = hwnd as HWND;
        let mut r = RECT::default();
        let mut p = POINT::default();
        GetClientRect(h, &mut r) != 0
            && ClientToScreen(h, &mut p) != 0
            && (p.x, p.y, r.right, r.bottom) == (b.x, b.y, b.w, b.h)
            && GetDpiForWindow(h) == b.dpi
            && IsWindowVisible(h) != 0
    }
}
pub(super) fn withdraw(hwnd: isize, token: usize) {
    if owned(hwnd, token) && !cloak(hwnd, true) {
        unsafe {
            ShowWindowAsync(hwnd as _, SW_HIDE);
        }
    }
}

/// One follow-up presentation callback even when DWM treats the cloaked window as occluded.
pub(super) fn finish_paint(hwnd: isize) {
    unsafe {
        PostMessageW(hwnd as _, WM_PAINT, 0, 0);
    }
}
