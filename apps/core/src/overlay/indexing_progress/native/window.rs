//! Only the GPUI owner thread touches the HWND. Tao reads the identity for
//! focus handoffs, never to move or show the notice cross-thread.
use std::{
    ptr,
    sync::atomic::{AtomicIsize, Ordering},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Globalization::{GetLocaleInfoEx, GetNumberFormatEx, LOCALE_SDECIMAL},
    Graphics::{
        Dwm::{DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint},
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub(super) const WIDTH: f32 = 340.;
pub(super) const HEIGHT: f32 = 104.;
const EDGE_PX: i32 = 16;
static OWNER: AtomicIsize = AtomicIsize::new(0);

pub(super) fn owner() -> HWND {
    OWNER.load(Ordering::Acquire) as HWND
}

unsafe extern "system" fn passive(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => return 0,
        WM_NCHITTEST => return HTCLIENT as isize,
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        WM_NCDESTROY => {
            let _ = OWNER.compare_exchange(hwnd as isize, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        WM_DISPLAYCHANGE => {
            // GPUI's default handler may call SW_SHOWNORMAL on unplug. Re-query
            // the primary work area without activating or restoring anything.
            super::MAIL.wake();
            return 0;
        }
        WM_DPICHANGED | WM_SETTINGCHANGE => super::MAIL.wake(),
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

pub(super) fn prepare(raw: isize) -> bool {
    let hwnd = raw as HWND;
    let required = (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize;
    unsafe {
        if hwnd.is_null() || SetWindowSubclass(hwnd, Some(passive), 0x4e4950, 0) == 0 {
            return false;
        }
        SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | required);
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & required != required {
            return false;
        }
        let round: i32 = 2; // DWMWCP_ROUND
        let none: u32 = 0xfffffffe; // DWMWA_COLOR_NONE
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as _, (&raw const round).cast(), 4);
        DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as _, (&raw const none).cast(), 4);
    }
    OWNER.store(raw, Ordering::Release);
    true
}

fn bounds(work: RECT, dpi: u32) -> Option<(i32, i32, i32, i32)> {
    let scale = dpi as f32 / 96.;
    let w = (WIDTH * scale).round() as i32;
    let h = (HEIGHT * scale).round() as i32;
    if w <= 0 || h <= 0 || w > work.right - work.left || h > work.bottom - work.top {
        return None;
    }
    Some((
        (work.right - w - EDGE_PX).max(work.left),
        (work.bottom - h - EDGE_PX).max(work.top),
        w,
        h,
    ))
}

pub(super) fn place() -> bool {
    let hwnd = owner();
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
        let (mut dpi, mut y_dpi) = (0, 0);
        if hwnd.is_null()
            || monitor.is_null()
            || GetMonitorInfoW(monitor, &mut info) == 0
            || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y_dpi) < 0
        {
            return false;
        }
        let Some((x, y, width, height)) = bounds(info.rcWork, dpi) else {
            return false;
        };
        // A cross-DPI move may accept a suggested rectangle synchronously.
        // Check before touching z-order, then allow at most one correction.
        for attempt in 0..=2 {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r) == 0 {
                return false;
            }
            if (r.left, r.top, r.right - r.left, r.bottom - r.top) == (x, y, width, height)
                && IsWindowVisible(hwnd) != 0
            {
                return true;
            }
            if attempt == 2 || SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            ) == 0 {
                return false;
            }
        }
    }
    false
}

/// Keep Windows' grouping rules (including e.g. 12,34,567). Ask NLS only
/// when a snapshot changes, never from the animation loop.
pub(super) fn format_count(count: u64) -> String {
    let plain = count.to_string();
    let input: Vec<u16> = plain.encode_utf16().chain([0]).collect();
    let mut result = [0u16; 128];
    let mut separator = [0u16; 16];
    unsafe {
        let n = GetNumberFormatEx(
            ptr::null(),
            0,
            input.as_ptr(),
            ptr::null(),
            result.as_mut_ptr(),
            result.len() as i32,
        );
        let d = GetLocaleInfoEx(
            ptr::null(),
            LOCALE_SDECIMAL,
            separator.as_mut_ptr(),
            separator.len() as i32,
        );
        if n <= 1 || d <= 1 {
            return plain;
        }
        let formatted = String::from_utf16_lossy(&result[..n as usize - 1]);
        let decimal = String::from_utf16_lossy(&separator[..d as usize - 1]);
        formatted.split(decimal.as_str()).next().unwrap_or(&plain).to_owned()
    }
}

#[cfg(test)]
mod gpui_indexing_window_tests {
    use super::*;

    #[test]
    fn logical_size_and_physical_inset_follow_the_work_area() {
        let work = RECT { left: -1920, top: 45, right: 0, bottom: 1020 };
        for (dpi, w, h) in [(96, 340, 104), (120, 425, 130), (144, 510, 156)] {
            assert_eq!(bounds(work, dpi), Some((-16 - w, 1004 - h, w, h)));
        }
        assert_eq!(bounds(work, 0), None);
        assert_eq!(bounds(RECT::default(), 96), None);
        let tight = RECT { left: 0, top: 0, right: 340, bottom: 104 };
        assert_eq!(bounds(tight, 96), Some((0, 0, 340, 104)));
    }

    #[test]
    fn prepared_window_cannot_activate_and_releases_its_identity_on_destroy() {
        // A hidden test HWND. No launcher, desktop reservation, or live index.
        unsafe {
            let h = CreateWindowExW(
                WS_EX_APPWINDOW,
                windows_sys::core::w!("STATIC"),
                ptr::null(),
                WS_POPUP,
                0, 0, 340, 104,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            assert!(!h.is_null());
            assert!(prepare(h as isize));
            assert_eq!(owner(), h);
            assert_eq!(IsWindowVisible(h), 0);
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            assert_eq!(style & WS_EX_APPWINDOW, 0);
            assert_ne!(style & WS_EX_NOACTIVATE, 0);
            assert_ne!(style & WS_EX_TOOLWINDOW, 0);
            assert_eq!(SendMessageW(h, WM_MOUSEACTIVATE, 0, 0), MA_NOACTIVATE as isize);
            assert_ne!(DestroyWindow(h), 0);
            assert!(owner().is_null());
        }
    }
}
