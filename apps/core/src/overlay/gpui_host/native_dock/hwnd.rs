//! The tool window belongs to GPUI. The Tao owner alone grants/revokes
//! composition; its permission check never hands an HWND to page content.
use super::super::{
    owned_contour::{self, Contour},
    owned_geometry::Rect,
};
use std::sync::{Mutex, atomic::Ordering};
static CLICK_AREA: Mutex<Option<super::model::HitArea>> = Mutex::new(None);
thread_local! {
    static HIT: std::cell::Cell<Option<super::model::HitArea>> = const { std::cell::Cell::new(None) };
    static DRAWN_STRIP: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

/// The strip the view actually draws, in physical pixels. A width transition
/// moves it between the settled widths; the clipped material and optical
/// sheets follow the drawn strip instead of jumping ahead of it.
pub(super) fn set_drawn_strip(width_px: Option<i32>) {
    DRAWN_STRIP.with(|cell| cell.set(width_px));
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
            *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let _ = super::HWND_NATIVE.compare_exchange(
                hwnd as isize,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            unsafe { DefSubclassProc(hwnd, msg, w, l) }
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE | WM_THEMECHANGED
        | WM_DWMCOMPOSITIONCHANGED => {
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
    let ok = raw != 0
        && unsafe {
            DwmSetWindowAttribute(raw as _, DWMWA_CLOAK as u32, &flag as *const i32 as _, 4) >= 0
        };
    if raw != 0 && (ok || on) {
        crate::overlay::gpui_acrylic::cloak_shadow(raw, on);
    }
    ok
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
fn measured_sheets(window: &gpui::Window, raw: isize) -> Option<MaterialSheets> {
    use crate::overlay::gpui_acrylic::Layout;
    let (w, h, dpi) = Layout::measured(window, raw)?;
    let area = HIT.get().filter(|a| (a.width, a.height) == (w, h))?;
    Some(material_sheets(area, dpi))
}

fn material_sheets(area: super::model::HitArea, dpi: u32) -> MaterialSheets {
    use crate::overlay::gpui_acrylic::Sheet;
    let (w, h) = (area.width, area.height);
    let strip_w = DRAWN_STRIP
        .with(|cell| cell.get())
        .map_or(area.strip_width, |drawn| drawn.clamp(0, area.width));
    let strip = Sheet {
        x: super::model::strip_offset_px(w, strip_w),
        y: h - area.strip_height,
        w: strip_w,
        h: area.strip_height,
        radius_dip: super::model::RADIUS as u16,
    };
    let picker = (area.picker_bottom() > 0).then_some(Sheet {
        x: 0, y: 0, w, h: area.picker_bottom(),
        radius_dip: super::model::RADIUS as u16,
    });
    MaterialSheets { w, h, dpi, strip, picker }
}

struct MaterialSheets {
    w: i32,
    h: i32,
    dpi: u32,
    strip: crate::overlay::gpui_acrylic::Sheet,
    picker: Option<crate::overlay::gpui_acrylic::Sheet>,
}

impl MaterialSheets {
    fn optical(&self) -> [Option<crate::overlay::refraction::dock::Sheet>; 2] {
        use crate::overlay::refraction::dock::Sheet as Lens;
        let lens = |a: crate::overlay::gpui_acrylic::Sheet| Lens {
            x: a.x as u32, y: a.y as u32, w: a.w as u32, h: a.h as u32,
            radius_dip: a.radius_dip,
        };
        [Some(lens(self.strip)), self.picker.map(lens)]
    }
}

pub(super) fn acrylic_layout(window: &gpui::Window, raw: isize) -> crate::overlay::gpui_acrylic::Layout {
    use crate::overlay::gpui_acrylic::Layout;
    let Some(s) = measured_sheets(window, raw) else { return Layout::Waiting };
    Layout::sheets(s.w, s.h, s.dpi, s.strip, s.picker)
}

pub(super) fn optical_plan(
    window: &gpui::Window, raw: isize, epoch: u32, has_picker: bool,
) -> Result<crate::overlay::refraction::dock::Plan, crate::overlay::refraction::dock::Declined> {
    use crate::overlay::refraction::dock::{Declined, Plan};
    let s = measured_sheets(window, raw).ok_or(Declined::PLACEMENT)?;
    if s.picker.is_some() != has_picker { return Err(Declined::PLACEMENT); }
    Plan::dock_measure(raw, epoch, (s.w as u32, s.h as u32), s.dpi, s.optical())
}

fn contours(area: super::model::HitArea, dpi: u32) -> Option<(Contour, Option<Contour>)> {
    let frame = Rect { left: 0, top: 0, width: area.width, height: area.height };
    let width = area.strip_width.min(area.width);
    let height = area.strip_height.min(area.height);
    let strip = Contour::measured(frame, Rect {
        left: super::model::strip_offset_px(area.width, width),
        top: area.height - height,
        width,
        height,
    }, dpi)?;
    let picker = if area.picker_bottom() > 0 {
        Some(Contour::measured(frame, Rect { height: area.picker_bottom(), ..frame }, dpi)?)
    } else {
        None
    };
    Some((strip, picker))
}

/// HTTRANSPARENT alone cannot pass clicks reliably across input threads.
/// Keep the chooser gap, side bands and fully transparent corners out of
/// both the input region and the full-client DWM material.
fn apply_input_region(raw: isize, area: super::model::HitArea, dpi: u32) -> bool {
    if HIT.get() == Some(area) {
        return true;
    }
    let Some((strip, picker)) = contours(area, dpi) else { return false };
    if !owned_contour::install(raw as _, std::iter::once(strip).chain(picker)) {
        return false;
    }
    HIT.set(Some(area));
    *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = Some(area);
    true
}
#[test]
fn gpui_dock_material_leaves_gap_and_exterior_clear() {
    for dpi in [96, 120, 144] {
        let px = |n: i32| n * dpi as i32 / 96;
        let area = super::model::HitArea {
            width: px(320),
            height: px(184),
            strip_width: px(200),
            strip_height: px(56),
            radius: px(16),
            picker_gap: px(8),
        };
        let (strip, picker) = contours(area, dpi).unwrap();
        let contains = |c: Contour, x, y| !c.bands(|l, t, r, b| !(l <= x && x < r && t <= y && y < b));
        assert!(contains(strip, px(160), area.height - 1));
        assert!(!contains(strip, px(60), px(128)));
        let picker = picker.unwrap();
        assert!(contains(picker, px(160), 0));
        assert!(!contains(picker, 0, 0));
        for y in area.picker_bottom()..area.height - area.strip_height {
            assert!(!contains(picker, px(160), y));
            assert!(!contains(strip, px(160), y));
        }
        let single = super::model::HitArea { width: px(200), height: px(56), ..area };
        let (strip, picker) = contours(single, dpi).unwrap();
        assert!(picker.is_none());
        assert!(!contains(strip, 0, 0));
    }
}

fn work_area_placement(
    r: RECT, dpi: u32, groups: usize, rows: usize, hold: Option<f32>, preview: bool,
) -> Option<(i32, i32, super::model::HitArea)> {
    let scale = dpi as f32 / 96.;
    let work_w = r.right - r.left;
    let work_h = r.bottom - r.top;
    if dpi == 0 || work_w < 1 || work_h < 1 { return None; }
    let work_dip = (work_w as f32 / scale, work_h as f32 / scale);
    let (mut w, h) = super::model::size(groups, rows, work_dip.0, work_dip.1);
    if preview {
        w = w.max(super::model::clamped_width(super::thumbnail::WIDTH, work_dip.0));
    }
    let (mut strip_w, strip_h) = super::model::size(groups, 0, work_dip.0, work_dip.1);
    if let Some(hold) = hold {
        // Keep the larger pre-transition strip so an animated collapse is
        // never clipped by the window edge. The view settles it with a
        // final place once the transition ends.
        let held = super::model::clamped_width(hold, work_dip.0);
        if held > strip_w {
            strip_w = held;
            w = w.max(strip_w);
        }
    }
    let (w, h) = ((w * scale).round() as i32, (h * scale).round() as i32);
    let area = super::model::HitArea {
        width: w,
        height: h,
        strip_width: (strip_w * scale).round() as i32,
        strip_height: (strip_h * scale).round() as i32,
        radius: (super::model::RADIUS * scale).round() as i32,
        picker_gap: (super::model::PICKER_GAP * scale).round() as i32,
    };
    let x = super::model::dock_left_px(r.left, work_w, w, area.strip_width);
    let y = (r.bottom - h - (super::model::BOTTOM_GAP * scale).round() as i32).max(r.top);
    Some((x, y, area))
}

#[test]
fn gpui_dock_maximized_work_area_covers_the_lens_even_with_a_reserved_bottom_edge() {
    use crate::overlay::refraction::dock::placement_test_crops;
    for dpi in [96u32, 120, 144] {
        let px = |logical: f32| (logical * dpi as f32 / 96.).round() as i32;
        for taskbar in [0, px(48.)] {
            // Same-monitor maximized window. Include an AppBar reservation,
            // negative virtual desktop origin and a small visible frame inset.
            let work = RECT { left: -1920, top: px(30.), right: 0, bottom: 1080 - taskbar };
            let source = (work.left + 2, work.top + 2, work.right - 2, work.bottom - 2);
            for rows in [0, 1, 20] {
                let (x, y, area) = work_area_placement(work, dpi, 5, rows, None, false).unwrap();
                let layout = material_sheets(area, dpi);
                let size = (area.width as u32, area.height as u32);
                let crops = placement_test_crops(size, dpi, layout.optical(), (x, y), source).unwrap();
                assert_eq!(crops[1].is_some(), rows != 0);
                for (l, t, r, b) in crops.into_iter().flatten() {
                    assert!(l >= source.0 && t >= source.1 && r <= source.2 && b <= source.3);
                }
                // A restored/short app or a different work area must not
                // lend pixels to the Dock below its actual visible frame.
                let short = (source.0, source.1, source.2, work.bottom - px(16.));
                assert!(placement_test_crops(size, dpi, layout.optical(), (x, y), short).is_none());
            }
        }
    }
}

#[test]
fn preview_expands_only_the_picker_and_respects_work_area() {
    for dpi in [96, 120, 144, 192] {
        for width in [320, 1920] {
            let work = RECT { left: 0, top: 0, right: width, bottom: 720 };
            let (_, _, strip) = work_area_placement(work, dpi, 1, 0, None, false).unwrap();
            let (_, _, area) = work_area_placement(work, dpi, 1, super::thumbnail::ROWS, None, true).unwrap();
            assert_eq!(strip.strip_width, area.strip_width);
            assert!(area.width > strip.width && area.width <= width);
            assert!(area.picker_bottom() > 0 && area.height <= 720);
        }
    }
}

pub(super) fn place(
    raw: isize, anchor: isize, groups: usize, rows: usize, hold: Option<f32>, preview: bool,
) -> bool {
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
        // Our bottom AppBar shrinks the shell work area by exactly the reserved
        // margin. Restore that bottom for placement so the Dock sits inside the
        // margin rather than on top of maximized windows above it.
        let mut base = mi.rcWork;
        base.bottom += super::reserve::reserved_bottom_px();
        let Some((x, y, area)) = work_area_placement(base, dpi, groups, rows, hold, preview) else {
            return false;
        };
        let (w, h) = (area.width, area.height);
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
        apply_input_region(raw, area, dpi)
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
        assert!(place(raw, raw, 3, 0, None, false));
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
