//! Exterior-only shadow on a nonactivating, desktop-click-through owned HWND.
//! It sits above the source's compositor tree, with no pixels over the face.
//! The material samples *behind* its HWND; don't tint the frost with our halo.
use super::{Geometry, Sheet};
use std::{cell::RefCell, collections::HashMap, ptr::null_mut, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DWMWA_CLOAKED, DwmGetWindowAttribute, DwmSetWindowAttribute},
        Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            ClientToScreen, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
            DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromWindow, SelectObject,
        },
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const UPDATE: u32 = WM_APP + 0x3a2;
const HOOK: usize = 0x4e53;
const STYLES: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
const PROP: *const u16 = windows_sys::w!("NexAcrylicAmbientShadow");
const PAD_DIP: f32 = 18.;
const FEATHER_DIP: f32 = 15.;
const MAX_PIXELS: i32 = 4_194_304;

thread_local! {
    static SHADOWS: RefCell<HashMap<isize, State>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds { left: i32, top: i32, width: i32, height: i32 }

#[derive(Clone, Copy)]
struct State {
    source: isize,
    geometry: Geometry,
    visible: Option<Halo>,
}

pub(super) struct Shadow { source: HWND, hwnd: HWND }

impl Shadow {
    pub(super) fn new(source: isize, geometry: Geometry) -> Option<Self> {
        if !geometry.sheets().all(|s| s.radius_dip > 0) || !allowed() {
            return None;
        }
        let source = source as HWND;
        if !attached(source).is_null() { return None; }
        let hwnd = create(source);
        if hwnd.is_null() { return None; }
        let linked = unsafe {
            SetWindowSubclass(source, Some(owner_proc), HOOK, hwnd as usize) != 0
                && SetPropW(source, PROP, hwnd) != 0
        };
        if !linked {
            unsafe {
                RemoveWindowSubclass(source, Some(owner_proc), HOOK);
                DestroyWindow(hwnd);
            }
            return None;
        }
        SHADOWS.with_borrow_mut(|map| map.insert(hwnd as isize, State { source: source as isize, geometry, visible: None }));
        // Creating or updating a shadow never waits for input or moves the
        // GPUI owner. If its frame is still cloaked, the Dock reveal queues it.
        wake(hwnd);
        Some(Self { source, hwnd })
    }
}

impl Drop for Shadow {
    fn drop(&mut self) {
        unlink(self.source, self.hwnd);
    }
}

fn attached(source: HWND) -> HWND { unsafe { GetPropW(source, PROP) } }
pub(super) fn is_attached(owner: isize, candidate: isize) -> bool {
    if owner == 0 || candidate == 0 { return false; }
    let (owner, candidate) = (owner as HWND, candidate as HWND);
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(candidate, &mut pid) != 0
            && pid == windows_sys::Win32::System::Threading::GetCurrentProcessId()
            && attached(owner) == candidate && GetWindow(candidate, GW_OWNER) == owner
            && GetWindowLongW(candidate, GWL_EXSTYLE) as u32 & STYLES == STYLES
    }
}
fn unlink(source: HWND, hwnd: HWND) {
    if attached(source) == hwnd {
        unsafe {
            RemovePropW(source, PROP);
            RemoveWindowSubclass(source, Some(owner_proc), HOOK);
            if GetWindow(hwnd, GW_OWNER) == source {
                DestroyWindow(hwnd);
            }
        }
    }
}

fn wake(shape: HWND) {
    unsafe { PostMessageW(shape, UPDATE, 0, 0); }
}

/// DWM cloak (Dock autohide/reveal) does not send WM_SHOWWINDOW to its owner.
/// Mirror cloak without changing owner geometry or activation or borrowing GPUI.
pub(super) fn cloak(source: isize, on: bool) {
    let hwnd = attached(source as _);
    if hwnd.is_null() || unsafe { GetWindow(hwnd, GW_OWNER) } != source as _ {
        return;
    }
    if on {
        let flag = 1_i32;
        if unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as _, (&raw const flag).cast(), 4) } < 0 {
            unsafe { ShowWindowAsync(hwnd, SW_HIDE); }
        }
    } else {
        // The companion will revalidate source bounds, visibility and lease
        // before uncloak, including if another hide already beat this message.
        wake(hwnd);
    }
}

fn allowed() -> bool {
    let mut hc = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let mut enabled = 0_i32;
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON == 0
            && SystemParametersInfoW(SPI_GETDROPSHADOW, 0, (&raw mut enabled).cast(), 0) != 0
            && enabled != 0
    }
}

unsafe extern "system" fn owner_proc(source: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, data: usize) -> LRESULT {
    let hwnd = data as HWND;
    if msg == WM_NCDESTROY { unlink(source, hwnd); }
    let result = unsafe { DefSubclassProc(source, msg, w, l) };
    if attached(source) == hwnd {
        match msg {
            WM_MOVE | WM_SIZE | WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SHOWWINDOW |
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED | WM_WINDOWPOSCHANGED => wake(hwnd),
            _ => {}
        }
    }
    result
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        UPDATE => { update(hwnd); return 0; }
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as _,
        WM_NCDESTROY => { SHADOWS.with_borrow_mut(|m| m.remove(&(hwnd as isize))); }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn create(source: HWND) -> HWND {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let class = windows_sys::w!("NexAmbientMaterialShadow");
    unsafe {
        let module = GetModuleHandleW(null_mut());
        if module.is_null() || !*REGISTERED.get_or_init(|| RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc), hInstance: module, lpszClassName: class, ..Default::default()
        }) != 0) {
            return null_mut();
        }
        CreateWindowExW(STYLES, class, null_mut(), WS_POPUP, 0, 0, 1, 1,
            source, null_mut(), module, null_mut())
    }
}

fn exact(source: HWND, geometry: Geometry) -> Option<Halo> {
    unsafe {
        let mut cloak = 0_i32;
        if IsWindowVisible(source) == 0 || IsIconic(source) != 0
            || DwmGetWindowAttribute(source, DWMWA_CLOAKED as _, (&raw mut cloak).cast(), 4) < 0
            || cloak != 0
        {
            return None;
        }
        let mut r = RECT::default();
        let mut origin = POINT::default();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as _, ..Default::default() };
        let mon = MonitorFromWindow(source, MONITOR_DEFAULTTONEAREST);
        if GetClientRect(source, &mut r) == 0 || (r.right, r.bottom) != geometry.size()
            || GetDpiForWindow(source) != geometry.dpi() || ClientToScreen(source, &mut origin) == 0
            || GetMonitorInfoW(mon, &mut info) == 0
        {
            return None;
        }
        Halo::new(origin.x, origin.y, info.rcWork, geometry)
    }
}

fn update(hwnd: HWND) {
    let Some(state) = SHADOWS.with_borrow(|map| map.get(&(hwnd as isize)).copied()) else { return };
    let source = state.source as HWND;
    if attached(source) != hwnd || unsafe { GetWindow(hwnd, GW_OWNER) } != source { return; }
    let now = exact(source, state.geometry).filter(|_| allowed());
    let visible = if let Some(next) = now {
        let b = next.bounds;
        let ok = unsafe {
            let placed = if state.visible == Some(next) {
                true
            } else if state.visible.is_some_and(|old| old.same_mask(next)) {
                SetWindowPos(hwnd, null_mut(), b.left, b.top, 0, 0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER) != 0
            } else {
                next.upload(hwnd)
            };
            let mut cloaked = 0_i32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as _, (&raw mut cloaked).cast(), 4);
            let clear = 0_i32;
            let uncloaked = cloaked == 0
                || DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as _, (&raw const clear).cast(), 4) >= 0;
            placed && uncloaked && (IsWindowVisible(hwnd) != 0
                || SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER | SWP_SHOWWINDOW) != 0)
        };
        if ok && state.visible.is_none() {
            crate::logging::info("[gpui] exterior material shadow shown");
        }
        ok.then_some(next)
    } else { None };
    if visible.is_none() { unsafe { ShowWindow(hwnd, SW_HIDE); } }
    SHADOWS.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&(hwnd as isize)) { s.visible = visible; }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Halo {
    bounds: Bounds,
    origin: (i32, i32),
    geometry: Geometry,
}

impl Halo {
    fn new(x: i32, y: i32, work: RECT, geometry: Geometry) -> Option<Self> {
        let (w, h) = geometry.size();
        let pad = (PAD_DIP * geometry.dpi() as f32 / 96.).ceil() as i32;
        let left = x.checked_sub(pad)?.max(work.left);
        let top = y.checked_sub(pad)?.max(work.top);
        let right = x.checked_add(w)?.checked_add(pad)?.min(work.right);
        let bottom = y.checked_add(h)?.checked_add(pad)?.min(work.bottom);
        let width = right.checked_sub(left)?;
        let height = bottom.checked_sub(top)?;
        if width <= 0 || height <= 0 || width.checked_mul(height)? > MAX_PIXELS {
            return None;
        }
        Some(Self { bounds: Bounds { left, top, width, height }, origin: (x, y), geometry })
    }

    fn same_mask(&self, other: Self) -> bool {
        self.geometry == other.geometry && self.bounds.width == other.bounds.width
            && self.bounds.height == other.bounds.height
            && (self.bounds.left - self.origin.0, self.bounds.top - self.origin.1)
                == (other.bounds.left - other.origin.0, other.bounds.top - other.origin.1)
    }

    fn paint(&self, pixels: &mut [u32]) {
        let b = self.bounds;
        let scale = self.geometry.dpi() as f32 / 96.;
        let dx = b.left - self.origin.0;
        let dy = b.top - self.origin.1;
        let pad = (PAD_DIP * scale).ceil() as i32;
        let dock_pair = if self.geometry.sheets().count() == 2 {
            self.geometry.sheets[0].zip(self.geometry.sheets[1])
        } else { None };
        for (j, row) in pixels.chunks_exact_mut(b.width as usize).enumerate() {
            let y = dy + j as i32;
            if let Some((strip, picker)) = dock_pair {
                // The 8-DIP bridge is only desktop: no rectangular dark gap,
                // not even when the picker and strip shadows overlap.
                if y >= picker.y + picker.h && y < strip.y { continue; }
            }
            for face in self.geometry.sheets() {
                if y < face.y - pad || y >= face.y + face.h + pad { continue; }
                let lo = (face.x - dx - pad).clamp(0, b.width) as usize;
                let hi = (face.x + face.w - dx + pad).clamp(0, b.width) as usize;
                let r = radius(face, scale);
                let center = ((face.x as f32 + r - dx as f32).ceil() as i32)
                    .clamp(lo as i32, hi as i32) as usize;
                let far = ((face.x as f32 + face.w as f32 - r - dx as f32).floor() as i32)
                    .clamp(center as i32, hi as i32) as usize;
                let inside = y >= face.y && y < face.y + face.h;
                let yy = y as f32 + 0.5;
                let alpha = |i: usize| {
                    let xx = (dx + i as i32) as f32 + 0.5;
                    if self.geometry.sheets().any(|s| distance(s, scale, xx, yy) < 0.5) {
                        return 0;
                    }
                    let shifted = distance(face, scale, xx, yy - 3. * scale);
                    let t = (1. - shifted.max(0.) / (FEATHER_DIP * scale)).clamp(0., 1.);
                    ((65. * t * t).round() as u32) << 24
                };
                let ranges = if inside && !face.shape.is_union() {
                    [lo..center, far..hi]
                } else {
                    [lo..hi, hi..hi]
                };
                for range in ranges {
                    for i in range { row[i] = row[i].max(alpha(i)); }
                }
            }
        }
    }

    fn upload(&self, hwnd: HWND) -> bool {
        let b = self.bounds;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: b.width,
                biHeight: -b.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let dest = POINT { x: b.left, y: b.top };
        let size = SIZE { cx: b.width, cy: b.height };
        let mut bits = null_mut();
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return false;
            }
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let mut ok = false;
            if !bitmap.is_null() && !bits.is_null() {
                // 32-bit top-down DIB: exactly width u32s per row, checked
                // dimensions above. Black RGB is already premultiplied.
                let len = (b.width * b.height) as usize;
                let start = bits.cast::<u32>();
                start.write_bytes(0, len);
                self.paint(std::slice::from_raw_parts_mut(start, len));
                let previous = SelectObject(dc, bitmap);
                if !previous.is_null() && previous as isize != -1 {
                    ok = UpdateLayeredWindow(
                        hwnd, null_mut(), &dest, &size, dc, &POINT::default(), 0, &blend, ULW_ALPHA,
                    ) != 0;
                    SelectObject(dc, previous);
                }
            }
            DeleteDC(dc);
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            ok
        }
    }
}


#[cfg(test)]
mod gpui_shadow_tests {
    use super::*;

    fn layout(dpi: u32, picker: bool) -> Geometry {
        let px = |n: i32| (n * dpi as i32 + 48) / 96;
        let (w, h) = (px(if picker { 280 } else { 200 }), px(if picker { 184 } else { 56 }));
        let strip = Sheet {
            x: (w - px(200)) / 2, y: h - px(56), w: px(200), h: px(56), radius_dip: 16,
    shape: crate::overlay::dock_shape::SheetShape::Rounded,
        };
        let menu = picker.then_some(Sheet { x: 0, y: 0, w, h: px(120), radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded });
        Geometry::new(w, h, dpi, strip, menu).unwrap()
    }

    #[test]
    fn shadow_never_covers_the_acrylic_face_corners_or_the_picker_gap() {
        let work = RECT { left: -900, top: -150, right: 0, bottom: 900 };
        for dpi in [96, 120, 144, 192] {
            for has_picker in [false, true] {
                let geometry = layout(dpi, has_picker);
                let halo = Halo::new(-800, 90, work, geometry).unwrap();
                let b = halo.bounds;
                let mut pixels = vec![0; (b.width * b.height) as usize];
                halo.paint(&mut pixels);
                for (i, pixel) in pixels.iter().enumerate() {
                    let x = b.left - halo.origin.0 + i as i32 % b.width;
                    let y = b.top - halo.origin.1 + i as i32 / b.width;
                    if geometry.sheets().any(|s| distance(s, dpi as f32 / 96., x as f32 + 0.5, y as f32 + 0.5) < 0.5)
                        || (has_picker && y >= geometry.sheets[1].unwrap().h && y < geometry.sheets[0].unwrap().y)
                    {
                        assert_eq!(*pixel, 0);
                    }
                    assert_eq!(*pixel & 0xffffff, 0); // premultiplied shadow, no color wash
                }
                let strip = geometry.sheets[0].unwrap();
                let v = |down| {
                    let i = (halo.origin.1 - b.top + strip.y + strip.h + down) * b.width
                        + halo.origin.0 - b.left + strip.x + strip.w / 2;
                    pixels[i as usize] >> 24
                };
                assert!(v(0) > v(8));
                assert!(v(8) > 0);
            }
        }
    }

    #[test]
    fn shadow_uses_work_area_caps_and_reuses_the_mask_during_motion() {
        let work = RECT { left: -900, top: -150, right: 0, bottom: 900 };
        let geometry = layout(144, false);
        let a = Halo::new(-800, 90, work, geometry).unwrap();
        let b = Halo::new(-700, 100, work, geometry).unwrap();
        assert!(a.same_mask(b));
        let edge = Halo::new(-900, 90, work, geometry).unwrap();
        assert_eq!(edge.bounds.left, work.left);
        assert!(!a.same_mask(edge));
        let huge = Geometry::new(4_000, 4_000, 96, Sheet { x: 0, y: 0, w: 4_000, h: 4_000, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded }, None).unwrap();
        assert!(Halo::new(0, 0, RECT { right: 4_000, bottom: 4_000, ..RECT::default() }, huge).is_none());
    }

    #[test]
    fn hidden_owned_layer_upload_is_click_through_and_dies_with_source() {
        let source = unsafe {
            CreateWindowExW(0, windows_sys::w!("STATIC"), null_mut(), WS_POPUP,
                20, 20, 200, 56, null_mut(), null_mut(), null_mut(), null_mut())
        };
        assert!(!source.is_null());
        let geometry = layout(96, false);
        let shadow = create(source);
        assert!(!shadow.is_null());
        let halo = Halo::new(20, 20, RECT { right: 500, bottom: 500, ..RECT::default() }, geometry).unwrap();
        unsafe {
            assert_eq!(GetWindow(shadow, GW_OWNER), source);
            assert_eq!(GetWindowLongPtrW(shadow, GWL_EXSTYLE) as u32 & STYLES, STYLES);
            assert!(halo.upload(shadow));
            assert_eq!(IsWindowVisible(shadow), 0);
            assert_ne!(GetForegroundWindow(), shadow);
            assert_ne!(DestroyWindow(source), 0);
            assert_eq!(IsWindow(shadow), 0);
        }
    }
}

fn radius(s: Sheet, scale: f32) -> f32 {
    (s.radius_dip as f32 * scale).min(s.w.min(s.h) as f32 / 2.)
}

fn distance(s: Sheet, scale: f32, x: f32, y: f32) -> f32 {
    let r = radius(s, scale);
    let x = x - s.x as f32;
    let y = y - s.y as f32;
    use crate::overlay::dock_shape::SheetShape;
    match s.shape {
        SheetShape::DockIslands { strip_x, strip_w, strip_h, box_x, box_w, box_h } => {
            return crate::overlay::dock_shape::union_sdf_offset(
                x, y, strip_x as f32, s.h as f32, r,
                strip_w as f32, strip_h as f32, box_x as f32, box_w as f32, box_h as f32,
            );
        }
        SheetShape::DockUnion { menu_w, strip_w, strip_h } => {
            return crate::overlay::dock_shape::union_sdf(
                x, y, s.w as f32, s.h as f32, r,
                menu_w as f32, strip_w as f32, strip_h as f32,
            );
        }
        SheetShape::Rounded => {}
    }
    let dx = (r - x.min(s.w as f32 - x)).max(0.);
    let dy = (r - y.min(s.h as f32 - y)).max(0.);
    (dx * dx + dy * dy).sqrt() - r
}
