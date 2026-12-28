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
    static TARGET: std::cell::Cell<Option<super::model::HitArea>> = const { std::cell::Cell::new(None) };
    static DRAWN: std::cell::Cell<Option<super::model::HitArea>> = const { std::cell::Cell::new(None) };
    static PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
const DOCK_REGION: u32 = WM_APP + 0x3bc;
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
        DOCK_REGION => {
            PENDING.set(false);
            let raw = hwnd as isize;
            if super::HWND_NATIVE.load(Ordering::Acquire) == raw
                && let Some(area) = DRAWN.get()
                && !apply_input_region(raw, area, unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) })
            {
                super::wake_if_open();
            }
            0
        }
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
            TARGET.set(None);
            DRAWN.set(None);
            PENDING.set(false);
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
pub(super) fn menu_height() -> i32 {
    TARGET.get().map_or(0, |area| area.menu_height)
}

/// SetWindowRgn can re-enter GPUI. Coalesce motion updates on this HWND's
/// message loop, after render releases its borrow, like native AppBar menus.
pub(super) fn draw_area(
    raw: isize, size: (i32, i32), strip: i32, progress: f32, scale: f32,
) -> Option<super::model::HitArea> {
    let target = TARGET.get().filter(|a| (a.width, a.height) == size)?;
    let area = target.sampled(strip, progress, scale);
    DRAWN.set(Some(area));
    if HIT.get() != Some(area) && !PENDING.replace(true)
        && unsafe { PostMessageW(raw as _, DOCK_REGION, 0, 0) } == 0
    {
        PENDING.set(false);
        super::wake_if_open();
    }
    Some(area)
}

fn measured_sheets(window: &gpui::Window, raw: isize) -> Option<MaterialSheets> {
    use crate::overlay::gpui_acrylic::Layout;
    let (w, h, dpi) = Layout::measured(window, raw)?;
    let area = DRAWN.get().filter(|a| (a.width, a.height) == (w, h))?;
    Some(material_sheets(area, dpi))
}

fn material_sheets(area: super::model::HitArea, dpi: u32) -> MaterialSheets {
    use crate::overlay::dock_shape::SheetShape;
    use crate::overlay::gpui_acrylic::Sheet;
    let (w, h) = (area.width, area.height);
    let strip_w = area.strip_width as u32;
    let strip_h = area.strip_height as u32;
    let (x, width, shape) = if area.menu_height > 0 && area.quick_h == 0 {
        (0, area.lane_width(), SheetShape::DockUnion {
            menu_w: area.menu_width as u32, strip_w, strip_h,
        })
    } else if area.pill_width > 0 {
        let (left, _, width, height) = area.panel_rect();
        let x = area.strip_left();
        // Only process the occupied span. The HWND's unused margins are
        // still available to the panel without resizing the swap chain.
        (x, left + width - x, SheetShape::DockIslands {
            strip_x: 0, strip_w, strip_h,
            box_x: (left - x) as u32, box_w: width as u32, box_h: height as u32,
        })
    } else {
        (area.strip_left(), area.strip_width, SheetShape::Rounded)
    };
    let sheet = Sheet {
        x, y: area.top(), w: width, h: h - area.top(),
        radius_dip: super::model::RADIUS as u16, shape,
    };
    MaterialSheets { w, h, dpi, sheet }
}

struct MaterialSheets {
    w: i32,
    h: i32,
    dpi: u32,
    sheet: crate::overlay::gpui_acrylic::Sheet,
}

impl MaterialSheets {
    fn optical(&self) -> [Option<crate::overlay::refraction::dock::Sheet>; 2] {
        use crate::overlay::refraction::dock::Sheet as Lens;
        let a = self.sheet;
        [Some(Lens {
            x: a.x as u32, y: a.y as u32, w: a.w as u32, h: a.h as u32,
            radius_dip: a.radius_dip,
            shape: a.shape,
        }), None]
    }
}

pub(super) fn acrylic_layout(window: &gpui::Window, raw: isize) -> crate::overlay::gpui_acrylic::Layout {
    use crate::overlay::gpui_acrylic::Layout;
    let Some(s) = measured_sheets(window, raw) else { return Layout::Waiting };
    Layout::sheets(s.w, s.h, s.dpi, s.sheet, None)
}

pub(super) fn optical_plan(
    window: &gpui::Window, raw: isize, epoch: u32, has_picker: bool,
) -> Result<crate::overlay::refraction::dock::Plan, crate::overlay::refraction::dock::Declined> {
    use crate::overlay::refraction::dock::{Declined, Plan};
    let s = measured_sheets(window, raw).ok_or(Declined::PLACEMENT)?;
    if s.sheet.shape.is_union() != has_picker { return Err(Declined::PLACEMENT); }
    Plan::dock_measure(raw, epoch, (s.w as u32, s.h as u32), s.dpi, s.optical())
}

/// HTTRANSPARENT alone cannot pass clicks reliably across input threads.
/// Keep the chooser gap, side bands and fully transparent corners out of
/// both the input region and the full-client DWM material.
fn apply_input_region(raw: isize, area: super::model::HitArea, dpi: u32) -> bool {
    if HIT.get() == Some(area) {
        return true;
    }
    let installed = if area.menu_height > 0 && area.quick_h == 0 {
        use crate::overlay::dock_shape::union_right_edge;
        let (w, h) = (area.lane_width() as f32, (area.height - area.top()) as f32);
        let (menu_w, strip_w, strip_h) = (
            area.menu_width as f32,
            area.strip_width as f32,
            area.strip_height as f32,
        );
        let radius = area.radius as f32;
        owned_contour::install_bands(raw as _, |push| {
            for y in area.top()..area.height {
                let yc = (y - area.top()) as f32 + 0.5;
                let right = union_right_edge(yc, w, h, radius, menu_w, strip_w, strip_h) + 2.0;
                let right = right.min(w).ceil() as i32;
                let left = (area.lane_width() - right).max(0);
                if right > left && !push(left, y, right, y + 1) {
                    return false;
                }
            }
            true
        })
    } else {
        let frame = Rect { left: 0, top: 0, width: area.width, height: area.height };
        let width = area.strip_width.min(area.width);
        let height = area.strip_height.min(area.height);
        let strip = Rect {
            left: area.strip_left(),
            top: area.height - height,
            width,
            height,
        };
        let mut rects = vec![strip];
        if area.pill_width > 0 {
            let (left, top, width, height) = area.panel_rect();
            rects.push(Rect { left, top, width, height });
        }
        let mut contours = Vec::with_capacity(rects.len());
        for rect in rects {
            let Some(mut contour) = Contour::measured(frame, rect, dpi) else { return false };
            contour.radius = (super::model::RADIUS * dpi as f32 / 96.)
                .min(rect.width.min(rect.height) as f32 * 0.5);
            contours.push(contour);
        }
        owned_contour::install(raw as _, contours)
    };
    if !installed {
        return false;
    }
    HIT.set(Some(area));
    *CLICK_AREA.lock().unwrap_or_else(|p| p.into_inner()) = Some(area);
    true
}
#[test]
fn gpui_dock_union_has_no_gap_and_clears_exterior_corners() {
    use crate::overlay::dock_shape::union_sdf;
    for dpi in [96, 120, 144] {
        let px = |n: i32| n * dpi as i32 / 96;
        let area = super::model::HitArea {
            width: px(209),
            height: px(184),
            strip_width: px(209),
            strip_height: px(56),
            menu_width: px(163),
            menu_height: px(184) - px(56),
            radius: px(16),
            pill_width: 0, pill_gap: 0, quick_h: 0,
        };
        let shape = material_sheets(area, dpi);
        assert!(shape.sheet.shape.is_union());
        assert_eq!((shape.sheet.w, shape.sheet.h), (area.width, area.height));
        let inner = |x, y| union_sdf(
            x as f32, y as f32, area.width as f32, area.height as f32,
            area.radius as f32, area.menu_width as f32, area.strip_width as f32,
            area.strip_height as f32,
        ) <= 0.0;
        // Midline has no gap between menu and strip.
        for y in 0..area.height {
            assert!(inner(area.width / 2, y));
        }
        assert!(inner(px(104), area.height - px(28)));
        assert!(inner(px(104), 2));
        // Outside the narrowed menu above the strip and outside the corners.
        assert!(!inner(2, px(60)));
        assert!(!inner(4, px(28)));
        assert!(!inner(0, 0));
        let single = super::model::HitArea {
            width: px(117), height: px(56), strip_width: px(117), menu_width: px(117),
            strip_height: px(56), menu_height: 0, radius: area.radius,
            pill_width: 0, pill_gap: 0, quick_h: 0,
        };
        assert!(!material_sheets(single, dpi).sheet.shape.is_union());
    }
}

fn work_area_placement(
    r: RECT, dpi: u32, groups: usize, rows: usize, max_rows: usize, hold: Option<f32>, preview: bool, quick_h: f32,
) -> Option<(i32, i32, super::model::HitArea)> {
    let scale = dpi as f32 / 96.;
    let work_w = r.right - r.left;
    let work_h = r.bottom - r.top;
    if dpi == 0 || work_w < 1 || work_h < 1 { return None; }
    let work_dip = (work_w as f32 / scale, work_h as f32 / scale);
    // Menu changes only replace the visible region, never the HWND or
    // either swap chain. Reserve enough for the largest current group, and
    // for the quick panel so opening it cannot resize the client either.
    let reserved = max_rows.max(rows).max(super::model::QUICK_RESERVE_ROWS);
    let (_, h) = super::model::size(groups, reserved, work_dip.0, work_dip.1);
    let (_, visible_h) = super::model::size(groups, rows, work_dip.0, work_dip.1);
    let (strip, strip_h) = super::model::size(groups, 0, work_dip.0, work_dip.1);
    let px = |dip: f32| (dip * scale).round() as i32;
    let max_w = work_w - px(12.);
    let gap = px(super::model::PILL_GAP);
    let min_strip = px(super::model::strip_width(1));
    // Leave a usable All apps button and at least one app. Extremely
    // narrow desktops use a single quick-settings target with no clock.
    let pill_w = if max_w >= min_strip + gap + px(super::model::PILL_W) {
        px(super::model::PILL_W)
    } else {
        px(64.)
    };
    if max_w < px(54.) + gap + pill_w || work_h < px(super::model::STRIP + 6.) {
        return None;
    }
    let held = super::model::clamped_width(hold.unwrap_or_default(), work_dip.0);
    let strip_w_px = px(strip.max(held)).min(max_w - gap - pill_w);
    let strip_h_px = px(strip_h);
    // Reserve the same HWND for every state. In the ideal layout both
    // islands center as a unit, the pill grows into the spare right margin.
    let panel = px(super::model::PANEL_W);
    let w = (strip_w_px + gap + pill_w + 2 * (panel - pill_w))
        .max(px(super::thumbnail::WIDTH) + gap + pill_w)
        .min(max_w);
    let quick_h = if quick_h > 0. { quick_h.min((h - 6.).max(strip_h)) } else { 0. };
    let h = px(h);
    let menu_w_px = if quick_h > 0. {
        panel.min(w - gap - min_strip).max(pill_w)
    } else if preview {
        px(super::thumbnail::WIDTH).min(w)
    } else {
        px(super::model::menu_width()).min(w)
    };
    let area = super::model::HitArea {
        width: w,
        height: h,
        strip_width: strip_w_px,
        strip_height: strip_h_px,
        menu_width: menu_w_px.max(0),
        menu_height: if quick_h > 0. {
            (quick_h * scale).round() as i32
        } else {
            (visible_h * scale).round() as i32 - strip_h_px
        },
        radius: (super::model::RADIUS * scale).round() as i32,
        pill_width: pill_w,
        pill_gap: gap,
        quick_h: (quick_h * scale).round() as i32,
    };
    let x = r.left + (work_w - w) / 2;
    let y = (r.bottom - h - (super::model::BOTTOM_GAP * scale).round() as i32).max(r.top);
    Some((x, y, area))
}

#[test]
fn gpui_dock_adapts_both_islands_without_covering_the_gap() {
    for dpi in [96, 120, 144, 168, 192] {
        let scale = dpi as f32 / 96.;
        for width in [320, 800, 1280, 1919] {
            let work = RECT { left: -width, right: 0, top: 25, bottom: 720 };
            for groups in [0, 1, 3, 8, 14, 100] {
                let place = |quick| work_area_placement(work, dpi, groups, 0, 6, None, false, quick).unwrap();
                let (x, y, closed) = place(0.);
                let (qx, qy, open) = place(420.);
                assert_eq!((x, y, closed.width, closed.height), (qx, qy, open.width, open.height));
                assert!(x >= work.left && x + closed.width <= work.right);
                let span = closed.strip_width + closed.pill_gap + closed.pill_width;
                assert!((2 * (x + closed.strip_left()) + span - work.left).abs() <= 2);
                assert_eq!(closed.panel_rect(), open.sampled(open.strip_width, 0., scale).panel_rect());
                for step in 0..=16 {
                    let area = open.sampled(open.strip_width, step as f32 / 16., scale);
                    let (left, top, w, h) = area.panel_rect();
                    assert!(area.strip_left() >= 0 && area.strip_width > 0);
                    assert!(left + w <= area.width && top >= 0 && top + h == area.height);
                    let mid = area.height - area.strip_height / 2;
                    assert!(area.contains(area.strip_left() + area.strip_width / 2, mid));
                    assert!(area.contains(left + w / 2, mid));
                    assert!(!area.contains(left - area.pill_gap / 2, mid));
                    assert!(!area.contains(left, top));
                    let sheet = material_sheets(area, dpi).sheet;
                    assert!(sheet.shape.valid(sheet.w as u32, sheet.h as u32));
                    assert_eq!((sheet.x, sheet.x + sheet.w), (area.strip_left(), left + w));
                }
            }
        }
    }
}

#[test]
fn gpui_dock_open_promote_and_close_never_resize_the_client() {
    let work = RECT { left: -1919, top: 30, right: 0, bottom: 1080 };
    for dpi in [96, 120, 144, 168] {
        for groups in [1, 2, 3, 5] {
            let (x, y, closed) = work_area_placement(work, dpi, groups, 0, 6, None, false, 0.).unwrap();
            let strip = material_sheets(closed, dpi).sheet;
            for rows in [1, 3, 6, 0] {
                let (left, top, area) = work_area_placement(work, dpi, groups, rows, 6, None, false, 0.).unwrap();
                assert_eq!((left, top, area.width, area.height), (x, y, closed.width, closed.height));
                assert_eq!(area.strip_width, closed.strip_width);
                assert_eq!(area.top() + area.menu_height, strip.y);
                let sheet = material_sheets(area, dpi).sheet;
                assert_eq!(sheet.y + sheet.h, area.height);
                // Strip and pill share one sheet now, open or closed.
                assert!(sheet.shape.is_union());
            }
        }
    }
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
                let (x, y, area) = work_area_placement(work, dpi, 5, rows, 20, None, false, 0.).unwrap();
                let layout = material_sheets(area, dpi);
                let size = (area.width as u32, area.height as u32);
                let crops = placement_test_crops(size, dpi, layout.optical(), (x, y), source).unwrap();
                assert!(crops[0].is_some());
                assert!(crops[1].is_none());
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
fn preview_never_resizes_the_client_and_respects_work_area() {
    for dpi in [96, 120, 144, 192] {
        for width in [320, 1920] {
            let work = RECT { left: 0, top: 0, right: width, bottom: 720 };
            let rows = super::thumbnail::ROWS;
            let (px, py, plain) = work_area_placement(work, dpi, 1, rows, rows, None, false, 0.).unwrap();
            let (x, y, area) = work_area_placement(work, dpi, 1, rows, rows, None, true, 0.).unwrap();
            let (qx, qy, quick) = work_area_placement(work, dpi, 1, 0, rows, None, false, 300.).unwrap();
            // The quick panel repaints inside the same reserved client too.
            assert_eq!((qx, qy, quick.width, quick.height), (px, py, plain.width, plain.height));
            assert!(quick.quick_h > 0 && quick.menu_height > 0);
            // On a work area wide enough for the reservation the pill sits
            // fully inside the client; tiny monitors clamp and scroll.
            if width == 1920 {
                assert!(quick.pill_left() + quick.pill_width <= quick.width);
                assert!(quick.panel_rect().0 + quick.panel_rect().2 <= quick.width);
            }
            // Preview only repaints inside the reserved client; the HWND,
            // strip geometry and work-area fit are identical either way.
            assert_eq!((x, y, area.width, area.height), (px, py, plain.width, plain.height));
            assert_eq!(plain.strip_width, area.strip_width);
            assert!(area.width > area.strip_width && area.width <= width);
            assert!(area.menu_height > 0 && area.height <= 720);
            let preview_px = (super::thumbnail::WIDTH * dpi as f32 / 96.).round() as i32;
            assert_eq!(area.menu_width, preview_px.min(area.width));
            let menu_px = (super::model::menu_width() * dpi as f32 / 96.).round() as i32;
            assert_eq!(plain.menu_width, menu_px.min(plain.width));
        }
    }
}

pub(super) fn place(
    raw: isize, anchor: isize, groups: usize, rows: usize, max_rows: usize, hold: Option<f32>, preview: bool, quick_h: f32,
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
        let Some((x, y, area)) = work_area_placement(base, dpi, groups, rows, max_rows, hold, preview, quick_h) else {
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
        // A new placement must have a real native region before grant.
        // A refresh of the same target must preserve any motion in flight.
        if TARGET.replace(Some(area)) != Some(area) {
            DRAWN.set(Some(area.sampled(area.strip_width, 1., dpi as f32 / 96.)));
        }
        apply_input_region(raw, DRAWN.get().unwrap_or(area), dpi)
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
        assert!(place(raw, raw, 3, 0, 3, None, false, 0.));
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
