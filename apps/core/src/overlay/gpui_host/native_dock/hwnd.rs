//! The tool window belongs to GPUI. The Tao owner alone grants/revokes
//! composition; its permission check never hands an HWND to page content.
use super::super::owned_window::shadow;
use std::sync::{Mutex, atomic::Ordering};
static CLICK_AREA: Mutex<Option<super::model::HitArea>> = Mutex::new(None);
thread_local! { static HIT:std::cell::Cell<Option<super::model::HitArea>>=const {std::cell::Cell::new(None)};}
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        // GPUI normally reserves invisible titlebar insets on Windows. All
        // pixels of this borderless popup, including at non-100% DPI, belong to the dock.
        WM_NCCALCSIZE => 0,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_NCHITTEST => {
            let mut point = windows_sys::Win32::Foundation::POINT {
                x: l as i16 as i32,
                y: (l >> 16) as i16 as i32,
            };
            if super::GRANTED.load(Ordering::Acquire) == 0
                || unsafe { windows_sys::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut point) }
                    == 0
                || !HIT
                    .get()
                    .is_some_and(|rect| rect.contains(point.x, point.y))
            {
                HTTRANSPARENT as i32 as isize
            } else {
                HTCLIENT as isize
            }
        }
        WM_DWMCOMPOSITIONCHANGED => {
            let result = unsafe { DefSubclassProc(hwnd, msg, w, l) };
            shadow::set(hwnd, HIT.get().is_none_or(|area| area.height == area.strip_height));
            result
        }
        WM_NCDESTROY => {
            HIT.set(None);
            *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let _ = super::HWND_NATIVE.compare_exchange(
                hwnd as isize,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            unsafe { DefSubclassProc(hwnd, msg, w, l) }
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            let r = unsafe { DefSubclassProc(hwnd, msg, w, l) };
            super::wake_if_open();
            r
        }
        _ => unsafe { DefSubclassProc(hwnd, msg, w, l) },
    }
}
/// GPUI hover does not always receive a leave across a disjoint Win32
/// region. Read the pointer against the same hit geometry as WM_NCHITTEST.
pub(super) fn pointer_inside(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    if unsafe {
        GetCursorPos(&mut point) == 0
            || windows_sys::Win32::Graphics::Gdi::ScreenToClient(raw as HWND, &mut point) == 0
    } {
        return false;
    }
    HIT.get()
        .is_some_and(|region| region.contains(point.x, point.y))
}

pub(super) fn screen_click_outside(
    raw: isize,
    mut point: windows_sys::Win32::Foundation::POINT,
) -> bool {
    if raw == 0
        || unsafe { windows_sys::Win32::Graphics::Gdi::ScreenToClient(raw as HWND, &mut point) }
            == 0
    {
        return false;
    }
    // Never block the existing low-level mouse hook on the GPUI owner.
    CLICK_AREA
        .try_lock()
        .ok()
        .is_some_and(|area| area.is_some_and(|region| !region.contains(point.x, point.y)))
}

pub(super) fn foreground() -> Option<super::model::WindowOwner> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut process) };
    (thread != 0 && process != 0 && process != std::process::id())
        .then_some(super::model::WindowOwner(hwnd as isize, process, thread))
}

pub(super) fn cloak(raw: isize, on: bool) -> bool {
    let flag = i32::from(on);
    raw != 0
        && unsafe {
            DwmSetWindowAttribute(raw as _, DWMWA_CLOAK as u32, &flag as *const i32 as _, 4) >= 0
        }
}
pub(super) fn conceal(raw: isize) {
    if raw != 0 && !cloak(raw, true) {
        unsafe {
            ShowWindowAsync(raw as _, SW_HIDE);
        }
    }
}
/// Run on the owner loop after synchronous cloaking. Reopen is serialized
/// there too, so an asynchronous SW_HIDE cannot overtake the next SW_SHOW.
pub(super) fn park(raw: isize) {
    if raw != 0 {
        unsafe {
            ShowWindow(raw as _, SW_HIDE);
        }
    }
}
pub(super) fn configure(raw: isize) -> bool {
    let hwnd = raw as HWND;
    if raw == 0 || !cloak(raw, true) {
        return false;
    }
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP as isize);
        let ex = (GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
            | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize)
            & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        if SetWindowSubclass(hwnd, Some(proc), 0x3651, 0) == 0 {
            return false;
        }
        let placed = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOACTIVATE,
        ) != 0
            && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_NOACTIVATE as isize != 0;
        if placed {
            shadow::set(hwnd, true);
        }
        placed
    }
}
/// HTTRANSPARENT only routes reliably between HWNDs on the same input
/// thread. Exclude the wide popup’s empty *side bands* from the HWND itself
/// and the transparent gap so clicks go straight to other applications. Keep the rectangular
/// outer mask outside GPUI's antialiased corners, not a jagged rounded GDI mask.
fn apply_input_region(raw: isize, area: super::model::HitArea) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, RGN_OR, SetWindowRgn,
    };
    let previous = HIT.get();
    if previous == Some(area) {
        return true;
    }
    let has_picker = area.height > area.strip_height;
    let had_picker = previous.is_some_and(|p| p.height > p.strip_height);
    unsafe {
        if has_picker {
            let top = area.height - area.strip_height;
            let x = super::model::strip_offset_px(area.width, area.strip_width);
            let region = CreateRectRgn(0, 0, area.width, area.picker_bottom());
            if region.is_null() {
                return false;
            }
            let strip = CreateRectRgn(x, top, x + area.strip_width, area.height);
            let joined = !strip.is_null() && CombineRgn(region, region, strip, RGN_OR) != 0;
            if !strip.is_null() {
                DeleteObject(strip);
            }
            // Win32 owns the region only after SetWindowRgn succeeds.
            if !joined || SetWindowRgn(raw as _, region, 1) == 0 {
                DeleteObject(region);
                return false;
            }
        } else if had_picker && SetWindowRgn(raw as _, std::ptr::null_mut(), 1) == 0 {
            return false;
        }
    }
    HIT.set(Some(area));
    if has_picker != had_picker {
        // The normal frame shadow follows one surface, not the chooser's
        // disjoint strip, gap, and popup. Leave that mask alone.
        shadow::set(raw as _, !has_picker);
    }
    *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = Some(area);
    true
}
pub(super) fn place(raw: isize, anchor: isize, groups: usize, rows: usize) -> bool {
    if raw == 0 || anchor == 0 {
        return false;
    }
    unsafe {
        let mon = MonitorFromWindow(anchor as _, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        let (mut dpi, mut y_dpi) = (0, 0);
        if GetMonitorInfoW(mon, &mut mi) == 0
            || GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut y_dpi) < 0
            || dpi == 0
        {
            return false;
        }
        let r = mi.rcWork;
        let scale = dpi as f32 / 96.;
        let work_w = r.right - r.left;
        let work_h = r.bottom - r.top;
        if work_w < 1 || work_h < 1 {
            return false;
        }
        let (w, h) = super::model::size(groups, rows, work_w as f32 / scale, work_h as f32 / scale);
        let (w, h) = ((w * scale).round() as i32, (h * scale).round() as i32);
        let (strip_w, strip_h) =
            super::model::size(groups, 0, work_w as f32 / scale, work_h as f32 / scale);
        let area = super::model::HitArea {
            width: w,
            height: h,
            strip_width: (strip_w * scale).round() as i32,
            strip_height: (strip_h * scale).round() as i32,
            radius: (super::model::RADIUS * scale).round() as i32,
            picker_gap: (super::model::PICKER_GAP * scale).round() as i32,
        };
        let x = super::model::dock_left_px(r.left, work_w, w, area.strip_width);
        let y = (r.bottom - h - (6. * scale).round() as i32).max(r.top);
        let mut curr = RECT::default();
        let mut client = RECT::default();
        // GPUI accepts the suggested WM_DPICHANGED rect synchronously. When
        // crossing monitors the first SetWindowPos may therefore be adjusted;
        // one correction after DPI settles avoids falling back unnecessarily.
        for _ in 0..2 {
            if GetWindowRect(raw as _, &mut curr) == 0 {
                return false;
            }
            let placed =
                curr.left == x && curr.top == y && curr.right == x + w && curr.bottom == y + h;
            if placed && IsWindowVisible(raw as _) != 0 {
                break;
            }
            if super::GRANTED.load(Ordering::Acquire) == 0 && !cloak(raw, true) {
                return false;
            }
            if SetWindowPos(
                raw as _,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) == 0
            {
                return false;
            }
        }
        apply_input_region(raw, area)
            && GetWindowRect(raw as _, &mut curr) != 0
            && curr.left == x
            && curr.top == y
            && GetClientRect(raw as _, &mut client) != 0
            && client.right - client.left == w
            && client.bottom - client.top == h
    }
}
/// Use the physical display rectangle rather than the changing work area:
/// Explorer hiding/reappearing intentionally moves the dock.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DisplayStamp {
    raw: isize,
    monitor: isize,
    bounds: [i32; 4],
    dpi: u32,
}

pub(super) fn display_stamp(raw: isize) -> Option<DisplayStamp> {
    use windows_sys::Win32::{Graphics::Gdi::MONITOR_DEFAULTTONULL, UI::HiDpi::GetDpiForWindow};
    unsafe {
        if raw == 0 || IsWindow(raw as _) == 0 {
            return None;
        }
        let monitor = MonitorFromWindow(raw as _, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        let dpi = GetDpiForWindow(raw as _);
        if dpi == 0 || monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let r = info.rcMonitor;
        Some(DisplayStamp { raw, monitor: monitor as isize, bounds: [r.left, r.top, r.right, r.bottom], dpi })
    }
}

pub(super) fn revealable(raw: isize) -> bool {
    let mut rc = RECT::default();
    raw != 0
        && unsafe {
            IsWindowVisible(raw as _) != 0
                && GetClientRect(raw as _, &mut rc) != 0
                && rc.right > rc.left
                && rc.bottom > rc.top
                && GetWindowLongPtrW(raw as _, GWL_EXSTYLE) & WS_EX_NOACTIVATE as isize != 0
        }
}
pub(super) fn matches_view(raw: isize, width: i32, height: i32) -> bool {
    let mut rc = RECT::default();
    width > 0
        && height > 0
        && raw != 0
        && unsafe {
            GetClientRect(raw as _, &mut rc) != 0 && rc.right == width && rc.bottom == height
        }
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    #[test]
    #[ignore = "requires a logged-in Windows desktop with DWM; creates only a disposable cloaked test window"]
    fn prepared_tool_is_not_foreground_hit_testable_or_in_the_taskbar() {
        use windows_sys::Win32::Foundation::POINT;
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // No real application is activated, minimized or closed. The test
        // window remains DWM-cloaked throughout and is destroyed on unwind.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                120,
                60,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
        let _guard = TestWindow(hwnd);
        let raw = hwnd as isize;
        assert!(configure(raw));
        assert!(place(raw, raw, 3, 0));
        assert!(revealable(raw)); // correct real client bounds and nonactivating style
        assert_ne!(crate::overlay::probe::cloaked(hwnd), 0);
        unsafe {
            assert_ne!(GetForegroundWindow(), hwnd);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            assert_ne!(ex & WS_EX_TOOLWINDOW as isize, 0);
            assert_eq!(ex & WS_EX_APPWINDOW as isize, 0);
            assert_eq!(
                SendMessageW(hwnd, WM_MOUSEACTIVATE, 0, 0),
                MA_NOACTIVATE as isize
            );
            let mut center = POINT { x: 20, y: 20 };
            assert_ne!(
                windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut center),
                0
            );
            let point = ((center.y as u16 as u32) << 16) | (center.x as u16 as u32);
            assert_eq!(
                SendMessageW(hwnd, WM_NCHITTEST, 0, point as isize),
                HTTRANSPARENT as i32 as isize
            );
            assert_ne!(GetForegroundWindow(), hwnd);
        }
    }
}
