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

/// Never drop a solid reading surface when Windows requests reduced transparency.
fn desktop_acrylic_allowed() -> bool {
    use windows_sys::Win32::{
        Graphics::Dwm::DwmIsCompositionEnabled,
        UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
    };
    let mut enabled = 0;
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as _,
        ..Default::default()
    };
    unsafe {
        DwmIsCompositionEnabled(&mut enabled) >= 0
            && enabled != 0
            && SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                &mut contrast as *mut _ as _,
                0,
            ) != 0
            && contrast.dwFlags & HCF_HIGHCONTRASTON == 0
            && crate::overlay::platform::transparency_enabled()
    }
}
fn attribute(hwnd: HWND, id: i32) -> Option<i32> {
    use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
    let mut value: i32 = 0;
    (unsafe { DwmGetWindowAttribute(hwnd, id as _, &mut value as *mut _ as _, 4) } >= 0)
        .then_some(value)
}
fn desktop_acrylic_active(hwnd: isize, dark: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::*;
    let h = hwnd as HWND;
    desktop_acrylic_allowed()
        && attribute(h, DWMWA_SYSTEMBACKDROP_TYPE) == Some(DWMSBT_TRANSIENTWINDOW)
        && attribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE).is_some_and(|v| (v != 0) == dark)
}
fn prepare_desktop_acrylic(hwnd: isize, dark: bool) -> bool {
    use windows_sys::Win32::{Graphics::Dwm::*, UI::Controls::MARGINS};
    let h = hwnd as HWND;
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let set = |id: i32, value: i32| unsafe {
        DwmSetWindowAttribute(h, id as _, &value as *const _ as _, 4) >= 0
    };
    desktop_acrylic_allowed()
        && unsafe { DwmExtendFrameIntoClientArea(h, &margins) >= 0 }
        && set(DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark))
        && set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW)
        && desktop_acrylic_active(hwnd, dark)
}

// GPUI needs its DirectComposition alpha swap chain. The independently
// transparent WebView2 presenter is not a GPUI swap chain.
pub(super) fn gpui_alpha(hwnd: isize) -> bool {
    unsafe { GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE) & WS_EX_NOREDIRECTIONBITMAP as isize != 0 }
}
pub(super) fn acrylic_active(hwnd: isize, dark: bool) -> bool {
    gpui_alpha(hwnd) && desktop_acrylic_active(hwnd, dark)
}
pub(super) fn prepare_acrylic(hwnd: isize, dark: bool) -> bool {
    gpui_alpha(hwnd) && prepare_desktop_acrylic(hwnd, dark)
}

pub(super) fn set_popup_acrylic(hwnd: isize, dark: bool) -> bool {
    prepare_desktop_acrylic(hwnd, dark)
}
pub(super) fn popup_acrylic_matches(hwnd: isize, dark: bool) -> bool {
    desktop_acrylic_active(hwnd, dark)
}
pub(super) fn clear_popup_acrylic(hwnd: isize) {
    use windows_sys::Win32::{Graphics::Dwm::*, UI::Controls::MARGINS};
    let none = DWMSBT_NONE;
    unsafe {
        DwmSetWindowAttribute(
            hwnd as _,
            DWMWA_SYSTEMBACKDROP_TYPE as _,
            &none as *const _ as _,
            4,
        );
        DwmExtendFrameIntoClientArea(hwnd as _, &MARGINS::default());
    }
}

#[cfg(test)]
mod gpui_acrylic_hwnd_tests {
    use super::*;
    #[test]
    fn missing_or_non_composited_window_never_advertises_desktop_acrylic() {
        assert!(!acrylic_active(0, true));
        assert!(!set_popup_acrylic(0, true));
        assert!(!popup_acrylic_matches(0, false));
        // Disposable, hidden plain HWND: it has no premultiplied GPUI content.
        // Never register an AppBar or change a desktop/user preference in CI.
        use windows::{Win32::UI::WindowsAndMessaging as wm, core::w};
        unsafe {
            let h = wm::CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                None,
                wm::WS_POPUP,
                0,
                0,
                760,
                30,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            assert!(!prepare_acrylic(h.0 as _, false));
            assert!(!acrylic_active(h.0 as _, false));
            wm::DestroyWindow(h).unwrap();
        }
    }
}
