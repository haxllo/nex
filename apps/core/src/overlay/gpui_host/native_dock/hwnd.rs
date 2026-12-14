//! The tool window belongs to GPUI. The Tao owner alone grants/revokes
//! composition; its permission check never hands an HWND to page content.
use std::sync::{Mutex, atomic::Ordering};
static CLICK_AREA: Mutex<Option<super::model::HitArea>> = Mutex::new(None);
thread_local! {
    static HIT: std::cell::Cell<Option<super::model::HitArea>> = const { std::cell::Cell::new(None) };
    static MASK_DPI: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    static POLICY_CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn take_policy_change() -> bool {
    POLICY_CHANGED.replace(false)
}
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
        WM_NCDESTROY => {
            HIT.set(None);
            MASK_DPI.set(None);
            *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let _ = super::HWND_NATIVE.compare_exchange(
                hwnd as isize,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            unsafe { DefSubclassProc(hwnd, msg, w, l) }
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE | WM_DWMCOMPOSITIONCHANGED
        | WM_THEMECHANGED => {
            // Never negotiate DWM or touch the registry inside a window procedure.
            if msg != WM_SETTINGCHANGE || w != SPI_SETWORKAREA as usize {
                POLICY_CHANGED.set(true);
            }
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
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOACTIVATE,
        ) != 0
            && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_NOACTIVATE as isize != 0
    }
}
/// HTTRANSPARENT only routes reliably between HWNDs on the same input
/// thread. Exclude the wide popup’s empty *side bands* from the HWND itself
/// and the transparent gap so clicks go straight to other applications.
/// A system backdrop fills the entire HWND, even behind zero-alpha GPUI
/// pixels. Limit it to the two optical contours while Acrylic is requested.
fn apply_input_region(raw: isize, area: super::model::HitArea, mask_dpi: Option<u32>) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, RGN_ERROR, RGN_OR, SetRectRgn, SetWindowRgn,
    };
    let previous = HIT.get();
    if previous == Some(area) && MASK_DPI.get() == mask_dpi {
        return true;
    }
    let has_picker = area.height > area.strip_height;
    let had_mask = MASK_DPI.get().is_some() || previous.is_some_and(|p| p.height > p.strip_height);
    unsafe {
        if let Some(dpi) = mask_dpi {
            let region = CreateRectRgn(0, 0, 0, 0);
            if region.is_null() {
                return false;
            }
            let band = CreateRectRgn(0, 0, 0, 0);
            let ok = !band.is_null() && contour_bands(area, dpi, |l, t, r, b| {
                SetRectRgn(band, l, t, r, b) != 0
                    && CombineRgn(region, region, band, RGN_OR) != RGN_ERROR
            });
            if !band.is_null() {
                DeleteObject(band);
            }
            if !ok || SetWindowRgn(raw as _, region, 1) == 0 {
                DeleteObject(region);
                return false;
            }
        } else if has_picker {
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
        } else if had_mask && SetWindowRgn(raw as _, std::ptr::null_mut(), 1) == 0 {
            return false;
        }
    }
    HIT.set(Some(area));
    MASK_DPI.set(mask_dpi);
    *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = Some(area);
    true
}

/// Preserve every partially covered pixel of the same 16-DIP quad the
/// launcher uses. Work in physical window coordinates, including the offset
/// of a narrow strip within a wider chooser. Neither surface fills the gap.
fn contour_bands(
    area: super::model::HitArea,
    dpi: u32,
    mut include: impl FnMut(i32, i32, i32, i32) -> bool,
) -> bool {
    use super::super::{owned_contour::Contour, owned_geometry::Rect};
    let window = Rect { left: 0, top: 0, width: area.width, height: area.height };
    let strip = Rect {
        left: super::model::strip_offset_px(area.width, area.strip_width),
        top: (area.height - area.strip_height).max(0),
        width: area.strip_width,
        height: area.height.min(area.strip_height),
    };
    let picker = Rect { height: area.picker_bottom(), ..window };
    let mut append = |bounds| {
        Contour::measured(window, bounds, dpi).is_some_and(|shape| shape.bands(&mut include))
    };
    append(strip) && (picker.height == 0 || append(picker))
}

pub(super) fn place(raw: isize, anchor: isize, groups: usize, rows: usize, contour: bool) -> bool {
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
        apply_input_region(raw, area, contour.then_some(dpi))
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

type PhysicalRect = (i32, i32, i32, i32);

/// This borderless popup has no nonclient insets. Reject a resize in
/// flight rather than sampling a stale rectangle from a previous layout.
pub(crate) fn glass_geometry(raw: isize) -> Option<(isize, PhysicalRect, PhysicalRect, u32)> {
    let stamp = display_stamp(raw)?;
    let [l, t, r, b] = stamp.bounds;
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(raw as _, &mut rc) } == 0 {
        return None;
    }
    let width = rc.right.checked_sub(rc.left)?;
    let height = rc.bottom.checked_sub(rc.top)?;
    matches_view(raw, width, height).then_some((
        stamp.monitor, (l, t, r, b), (rc.left, rc.top, width, height), stamp.dpi,
    ))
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
        assert!(place(raw, raw, 3, 0, false));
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

#[cfg(test)]
mod gpui_dock_acrylic_region_tests {
    use super::contour_bands;
    use super::super::model::{HitArea, RADIUS, strip_offset_px};

    #[test]
    fn rounded_union_preserves_the_strip_anchor_gap_and_clear_corners() {
        for dpi in [96u32, 120, 144, 192] {
            let px = |dip: f32| (dip * dpi as f32 / 96.).round() as i32;
            for picker in [false, true] {
                let area = HitArea {
                    width: px(if picker { 256. } else { 117. }),
                    height: px(if picker { 146. } else { 56. }),
                    strip_height: px(56.),
                    strip_width: px(117.),
                    picker_gap: px(8.),
                    radius: px(RADIUS),
                };
                let left = strip_offset_px(area.width, area.strip_width);
                let top = area.height - area.strip_height;
                let mut rows = vec![None; area.height as usize];
                assert!(contour_bands(area, dpi, |l, t, r, b| {
                    assert!(0 <= l && l < r && r <= area.width);
                    assert!(0 <= t && t < b && b <= area.height);
                    for y in t..b {
                        assert_eq!(rows[y as usize].replace((l, r)), None);
                    }
                    true
                }));
                for (y, row) in rows.iter().enumerate() {
                    let y = y as i32;
                    if y >= area.picker_bottom() && y < top {
                        assert!(row.is_none());
                        continue;
                    }
                    let (l, r) = row.unwrap();
                    let (x, width, local, h) = if y < top {
                        (0, area.width, y, area.picker_bottom())
                    } else {
                        (left, area.strip_width, y - top, area.strip_height)
                    };
                    assert_eq!(l - x, x + width - r);
                    assert!(l >= x && l < x + width / 2);
                    if local == 0 || local == h - 1 {
                        assert!(l > x);
                    }
                    if local == h / 2 {
                        assert_eq!((l, r), (x, x + width));
                    }
                }
                assert!(!contour_bands(area, dpi, |_, _, _, _| false));
            }
        }
    }

    #[test]
    fn real_window_region_follows_shape_changes_and_releases_the_old_mask() {
        use crate::overlay::gpui_host::inside_region;
        use std::ptr::null_mut;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // Hidden STATIC only; never show, activate, or touch Explorer.
        let hwnd = unsafe {
            CreateWindowExW(
                0, windows_sys::w!("STATIC"), null_mut(), WS_POPUP, 0, 0, 256, 146,
                null_mut(), null_mut(), null_mut(), null_mut(),
            )
        };
        assert!(!hwnd.is_null());
        let raw = hwnd as isize;
        let picker = HitArea {
            width: 256, height: 146, strip_width: 117, strip_height: 56,
            radius: 16, picker_gap: 8,
        };
        let resting = HitArea { width: 117, height: 56, ..picker };
        assert!(super::apply_input_region(raw, picker, Some(96)));
        assert!(!inside_region(hwnd, 0, 0));
        assert!(inside_region(hwnd, 128, 20));
        assert!(!inside_region(hwnd, 128, 85));
        assert!(!inside_region(hwnd, 3, 110));
        assert!(inside_region(hwnd, 128, 110));
        assert!(super::apply_input_region(raw, resting, Some(96)));
        assert!(!inside_region(hwnd, 0, 0));
        assert!(inside_region(hwnd, 58, 27));
        assert!(!inside_region(hwnd, 128, 110));
        // Same measurables, different material: the cache cannot skip this.
        assert!(super::apply_input_region(raw, resting, None));
        assert!(inside_region(hwnd, 0, 0));
        super::HIT.set(None);
        *super::CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = None;
        unsafe { DestroyWindow(hwnd) };
    }
}
