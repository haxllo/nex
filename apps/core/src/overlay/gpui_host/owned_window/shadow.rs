//! Developer-only shadow for the opaque Launcher. A region-clipped GPUI
//! surface cannot paint outside its silhouette. The companion is unowned
//! (owned windows are always above their owner) and never takes input.
use super::{ACTIVE, EXCLUDED, Rect, STYLE, chrome, measured_rects};
use super::super::owned_contour::Contour;
use std::{cell::Cell, ptr::null_mut, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
        GetMonitorInfoW, MONITORINFO, SelectObject,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GW_HWNDPREV, GetForegroundWindow,
            GetWindow, GetWindowDisplayAffinity, IsIconic, IsWindowVisible, MA_NOACTIVATE,
            PostMessageW, RegisterClassW, SPI_GETDROPSHADOW, SPI_GETHIGHCONTRAST,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowPos,
            SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WA_INACTIVE,
            WDA_EXCLUDEFROMCAPTURE, WM_ACTIVATE, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED,
            WM_DWMCOMPOSITIONCHANGED, WM_MOUSEACTIVATE, WM_MOVE, WM_NCDESTROY,
            WM_SETTINGCHANGE, WM_SHOWWINDOW, WM_SIZE, WM_THEMECHANGED, WM_WINDOWPOSCHANGED,
            WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
            WS_POPUP,
        },
    },
};

const SYNC: u32 = WM_APP + 0x3a2;
// HTTRANSPARENT alone only passes input to windows on the same thread.
// A layered WS_EX_TRANSPARENT window passes it through across processes.
const STYLES: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
thread_local! {
    static CURRENT: Cell<HWND> = const { Cell::new(null_mut()) };
    static TICKET: Cell<usize> = const { Cell::new(0) };
}

fn enabled() -> bool {
    static OPT_IN: OnceLock<bool> = OnceLock::new();
    *OPT_IN.get_or_init(|| {
        std::env::var("NEX_GPUI_LAUNCHER_SHADOW_PREVIEW").as_deref() == Ok("1")
    })
}

fn invalidate() -> usize {
    let next = TICKET.get().wrapping_add(1);
    TICKET.set(next);
    next
}

pub(super) fn retire() {
    if enabled() {
        destroy();
    }
}

fn destroy() {
    invalidate();
    let hwnd = CURRENT.replace(null_mut());
    if !hwnd.is_null() {
        unsafe { DestroyWindow(hwnd) };
    }
}

fn eligible() -> bool {
    STYLE.get().is_opaque() && EXCLUDED.get() && chrome::custom()
}

pub(super) fn queue(hwnd: HWND) {
    if enabled() && eligible() {
        // Never put GDI work on the synchronous placement/focus path.
        unsafe { PostMessageW(hwnd, SYNC, invalidate(), 0) };
    }
}

pub(super) fn message(hwnd: HWND, msg: u32, w: WPARAM) -> bool {
    if !enabled() {
        return false;
    }
    match msg {
        SYNC => {
            if w == TICKET.get() && CURRENT.get().is_null() {
                sync(hwnd, w);
            }
            return true;
        }
        WM_ACTIVATE if w as u16 as u32 == WA_INACTIVE => retire(),
        WM_ACTIVATE => queue(hwnd),
        WM_SHOWWINDOW if w == 0 => retire(),
        WM_NCDESTROY | WM_MOVE | WM_SIZE | WM_DPICHANGED | WM_DISPLAYCHANGE
        | WM_THEMECHANGED | WM_SETTINGCHANGE | WM_DWMCOMPOSITIONCHANGED => retire(),
        WM_WINDOWPOSCHANGED if !CURRENT.get().is_null() => unsafe {
            if IsWindowVisible(hwnd) == 0 || GetWindow(CURRENT.get(), GW_HWNDPREV) != hwnd {
                retire();
            }
        },
        _ => {}
    }
    false
}

fn preferences_allow() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let mut shadows = 0i32;
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON == 0
            && SystemParametersInfoW(SPI_GETDROPSHADOW, 0, (&raw mut shadows).cast(), 0) != 0
            && shadows != 0
    }
}

unsafe extern "system" fn shadow_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as _;
    }
    if msg == WM_NCDESTROY && CURRENT.get() == hwnd {
        CURRENT.set(null_mut());
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn create(bounds: Rect) -> HWND {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let class = windows_sys::w!("NexOpaqueLauncherShadowPreview");
    unsafe {
        let module = GetModuleHandleW(null_mut());
        if module.is_null() || !*REGISTERED.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(shadow_proc),
                hInstance: module,
                lpszClassName: class,
                ..Default::default()
            }) != 0
        }) {
            return null_mut();
        }
        CreateWindowExW(
            STYLES, class, null_mut(), WS_POPUP, bounds.left, bounds.top,
            bounds.width, bounds.height, null_mut(), null_mut(), module, null_mut(),
        )
    }
}

fn sync(panel: HWND, ticket: usize) {
    let Some(session) = ACTIVE.get().filter(|s| s.hwnd == panel as isize) else { return };
    let Some(client) = session.applied else { return };
    let current = || {
        TICKET.get() == ticket
            && eligible()
            && session.background == Some(STYLE.get())
            && unsafe {
                GetForegroundWindow() == panel && IsWindowVisible(panel) != 0 && IsIconic(panel) == 0
            }
            && measured_rects(panel).is_some_and(|(_, rect)| rect == client)
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !current() || !preferences_allow()
        || unsafe { GetMonitorInfoW(session.monitor as _, &mut info) } == 0
    {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(panel) };
    let Some(halo) = Halo::new(client, info.rcWork, dpi) else { return };
    let hwnd = create(halo.bounds);
    if hwnd.is_null() {
        crate::logging::warn("[gpui] launcher shadow preview unavailable: window creation");
        return;
    }
    if !current() || !CURRENT.get().is_null() {
        unsafe { DestroyWindow(hwnd) };
        return;
    }
    CURRENT.set(hwnd);
    let valid = || CURRENT.get() == hwnd && current();
    let mut affinity = 0;
    let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE;
    // Upload and establish z-order while still hidden. Only move the companion;
    // never raise the panel or alter its region, work area, or capture policy.
    let shown = unsafe {
        halo.upload(hwnd) && valid()
            && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
            && GetWindowDisplayAffinity(hwnd, &mut affinity) != 0
            && affinity == WDA_EXCLUDEFROMCAPTURE
            && valid()
            && SetWindowPos(hwnd, panel, 0, 0, 0, 0, flags) != 0
            && valid() && GetWindow(hwnd, GW_HWNDPREV) == panel
            && SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0,
                flags | SWP_NOZORDER | SWP_SHOWWINDOW) != 0
            && valid() && GetWindow(hwnd, GW_HWNDPREV) == panel
            && IsWindowVisible(hwnd) != 0
    };
    if shown {
        crate::logging::info("[gpui] launcher layered shadow preview presented");
    } else if CURRENT.get() == hwnd {
        retire();
        crate::logging::warn("[gpui] launcher shadow preview skipped: upload, affinity or placement");
    }
}

struct Halo {
    bounds: Rect,
    face: Rect,
    radius: f32,
    scale: f32,
}

impl Halo {
    fn new(face: Rect, work: windows_sys::Win32::Foundation::RECT, dpi: u32) -> Option<Self> {
        let radius = Contour::measured(face, face, dpi)?.radius;
        let scale = dpi as f32 / 96.;
        let pad = (19. * scale).ceil() as i32;
        let left = face.left.checked_sub(pad)?.max(work.left);
        let top = face.top.checked_sub(pad)?.max(work.top);
        let right = face.left.checked_add(face.width)?.checked_add(pad)?.min(work.right);
        let bottom = face.top.checked_add(face.height)?.checked_add(pad)?.min(work.bottom);
        let width = right.checked_sub(left)?;
        let height = bottom.checked_sub(top)?;
        // Fail closed on invalid or excessive allocations. No effect on placement.
        if width < face.width || height < face.height || width.checked_mul(height)? > 4_194_304
            || left > face.left || top > face.top
            || right < face.left + face.width || bottom < face.top + face.height
        {
            return None;
        }
        Some(Self { bounds: Rect { left, top, width, height }, face, radius, scale })
    }

    // Pixel centres relative to the settled client. Keep the entire face,
    // including its antialiasing ramp, transparent. The shadow falls 3 DIP.
    fn alpha(&self, x: f32, y: f32) -> u8 {
        let r = self.radius;
        let dx = (r - x.min(self.face.width as f32 - x)).max(0.);
        let distance = |y: f32| {
            let dy = (r - y.min(self.face.height as f32 - y)).max(0.);
            (dx * dx + dy * dy).sqrt() - r
        };
        if distance(y) < 0.5 {
            return 0;
        }
        let t = (1. - distance(y - 3. * self.scale) / (16. * self.scale)).clamp(0., 1.);
        (68. * t * t).round() as u8
    }

    fn paint(&self, pixels: &mut [u32]) {
        let b = self.bounds;
        let inset = (self.face.left - b.left) as usize;
        let right = inset + self.face.width as usize;
        let edge = self.radius.ceil() as usize;
        for (j, row) in pixels.chunks_exact_mut(b.width as usize).enumerate() {
            let y = (b.top - self.face.top) as f32 + j as f32 + 0.5;
            let pixel = |i| (self.alpha(i as f32 + 0.5 - inset as f32, y) as u32) << 24;
            if y > 0. && y < self.face.height as f32 && right > inset + 2 * edge {
                // The bitmap starts at zero. Skip the wide transparent interior.
                for i in 0..inset + edge {
                    row[i] = pixel(i);
                }
                for i in right - edge..row.len() {
                    row[i] = pixel(i);
                }
            } else {
                for (i, p) in row.iter_mut().enumerate() {
                    *p = pixel(i);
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
                if !previous.is_null() {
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
mod tests {
    use super::*;
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{GW_OWNER, GWL_EXSTYLE, GetWindowLongPtrW, IsWindow},
    };

    #[test]
    fn gpui_launcher_shadow_matches_contour_without_covering_its_edge() {
        let work = RECT { left: -1920, top: -50, right: 0, bottom: 1030 };
        for dpi in [96, 120, 144] {
            for height in [64, 186, 417, 557] {
                let face = Rect {
                    left: -1800, top: 20, width: 784 * dpi / 96, height: height * dpi / 96,
                };
                let halo = Halo::new(face, work, dpi as u32).unwrap();
                let b = halo.bounds;
                assert_eq!(halo.radius, 16. * halo.scale);
                let mut pixels = vec![0u32; (b.width * b.height) as usize];
                halo.paint(&mut pixels);
                let at = |x, y| {
                    pixels[((face.top - b.top + y) * b.width + face.left - b.left + x) as usize]
                };
                let centre = face.width / 2;
                assert_eq!(at(centre, 0), 0);
                assert_eq!(at(centre, face.height / 2), 0);
                assert!(at(centre, -1) > at(centre, -6));
                assert!(at(centre, face.height) > at(centre, -1));
                assert!(at(0, 0) > 0);
                assert!(pixels.iter().all(|p| p & 0x00ff_ffff == 0));
                assert!(Contour::measured(face, face, dpi as u32).unwrap().bands(|l, t, r, b| {
                    (t..b).all(|y| at(l, y) == 0 && at(r - 1, y) == 0)
                }));
            }
        }
    }

    #[test]
    fn gpui_launcher_shadow_clips_only_the_halo_and_bounds_allocation() {
        let work = RECT { left: -800, top: -100, right: 0, bottom: 410 };
        let face = Rect { left: -800, top: -92, width: 800, height: 500 };
        let halo = Halo::new(face, work, 144).unwrap();
        assert_eq!(halo.bounds, Rect { left: -800, top: -100, width: 800, height: 510 });
        assert!(Halo::new(face, work, 0).is_none());
        assert!(Halo::new(Rect { left: -801, ..face }, work, 96).is_none());
        let huge = Rect { left: 0, top: 0, width: 4096, height: 4096 };
        let screen = RECT { left: 0, top: 0, right: 4096, bottom: 4096 };
        assert!(Halo::new(huge, screen, 96).is_none());
        assert!(Halo::new(Rect { left: i32::MAX, ..face }, work, 96).is_none());
    }

    #[test]
    fn gpui_launcher_shadow_hidden_upload_never_owns_or_activates_a_window() {
        let face = Rect { left: 30, top: 30, width: 80, height: 60 };
        let work = RECT { left: 0, top: 0, right: 140, bottom: 120 };
        let halo = Halo::new(face, work, 96).unwrap();
        let hwnd = create(halo.bounds);
        assert!(!hwnd.is_null());
        let pending = invalidate();
        CURRENT.set(hwnd);
        unsafe {
            assert_eq!(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & STYLES, STYLES);
            assert!(GetWindow(hwnd, GW_OWNER).is_null());
            assert!(halo.upload(hwnd));
            assert_eq!(IsWindowVisible(hwnd), 0);
            assert_ne!(GetForegroundWindow(), hwnd);
            destroy();
            assert_ne!(TICKET.get(), pending);
            assert_eq!(IsWindow(hwnd), 0);
        }
        assert!(CURRENT.get().is_null());
    }
}
