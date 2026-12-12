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
    // The AppBar is a fixed edge strip, not a normal titleless GPUI window.
    // GPUI adds its own non-client insets even after the style is WS_POPUP.
    // The full outer rectangle must be drawable and hit-testable.
    if msg == WM_NCCALCSIZE {
        return 0;
    }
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
pub(super) fn prepare(hwnd: isize, token: usize, b: Band) -> Result<(), String> {
    unsafe {
        let h = hwnd as HWND;
        if SetPropW(h, PROP.as_ptr(), token as _) == 0 {
            return Err(format!(
                "set window owner: {}",
                std::io::Error::last_os_error()
            ));
        }
        if !cloak(hwnd, true) {
            return Err("DWM refused to cloak the window".into());
        }
        let style = WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
        SetWindowLongPtrW(h, GWL_STYLE, style as isize);
        let actual_style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        if actual_style & style != style || actual_style & (WS_CAPTION | WS_THICKFRAME) != 0 {
            return Err(format!("borderless style rejected: 0x{actual_style:08x}"));
        }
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
            return Err("nonactivating tool-window styles rejected".into());
        }
        if !install_subclass(h) {
            return Err("could not install borderless, nonactivating window handler".into());
        }
        if SetWindowPos(
            h,
            HWND_TOPMOST,
            b.x,
            b.y,
            b.w,
            b.h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        ) == 0
        {
            return Err(format!(
                "set band position: {}",
                std::io::Error::last_os_error()
            ));
        }
        let actual = client_band(h);
        let visible = IsWindowVisible(h) != 0;
        if actual != Some(b) || !visible {
            return Err(format!(
                "expected client band {b:?}; observed {actual:?}, visible={visible}"
            ));
        }
        Ok(())
    }
}

fn install_subclass(hwnd: HWND) -> bool {
    unsafe { SetWindowSubclass(hwnd, Some(no_activate), 0x4e4252, 0) != 0 }
}

fn client_band(h: HWND) -> Option<Band> {
    unsafe {
        let mut r = RECT::default();
        let mut p = POINT::default();
        if GetClientRect(h, &mut r) == 0 || ClientToScreen(h, &mut p) == 0 {
            return None;
        }
        Some(Band {
            x: p.x,
            y: p.y,
            w: r.right,
            h: r.bottom,
            dpi: GetDpiForWindow(h),
        })
    }
}

pub(super) fn placed(hwnd: isize, b: Band) -> bool {
    client_band(hwnd as HWND) == Some(b) && unsafe { IsWindowVisible(hwnd as HWND) != 0 }
}
pub(super) fn withdraw(hwnd: isize, token: usize) {
    if owned(hwnd, token) && !cloak(hwnd, true) {
        unsafe {
            ShowWindowAsync(hwnd as _, SW_HIDE);
        }
    }
}

/// Synchronize GPUI's cached size after the non-client style changed. Native
/// geometry is the authority; never pass proposed or unvalidated dimensions.
pub(super) fn sync_client_size(hwnd: isize, b: Band) {
    if placed(hwnd, b)
        && let (Ok(w), Ok(h)) = (u16::try_from(b.w), u16::try_from(b.h))
    {
        let size = (u32::from(w) | (u32::from(h) << 16)) as isize;
        unsafe { PostMessageW(hwnd as _, WM_SIZE, SIZE_RESTORED as usize, size) };
    }
}

/// Request an explicit platform paint turn even while DWM cloaks the strip.
pub(super) fn finish_paint(hwnd: isize) {
    unsafe {
        PostMessageW(hwnd as _, WM_PAINT, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reproduce the pinned GPUI titleless window's client-inset behavior
    // without starting GPUI, reserving an AppBar, showing or focusing a window.
    unsafe extern "system" fn titleless(
        hwnd: HWND,
        msg: u32,
        w: WPARAM,
        l: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if msg == WM_NCCALCSIZE && w != 0 {
            let p = l as *mut NCCALCSIZE_PARAMS;
            unsafe { (*p).rgrc[0].top += 8 };
            return 0;
        }
        unsafe { DefSubclassProc(hwnd, msg, w, l) }
    }

    #[test]
    fn gpui_appbar_client_band_has_no_titleless_insets() {
        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                unsafe { DestroyWindow(self.0) };
            }
        }
        unsafe {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                40,
                40,
                720,
                30,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!h.is_null());
            let _guard = TestWindow(h);
            let b = Band {
                x: 40,
                y: 40,
                w: 720,
                h: 30,
                dpi: GetDpiForWindow(h),
            };
            let position = || {
                assert_ne!(
                    SetWindowPos(
                        h,
                        std::ptr::null_mut(),
                        b.x,
                        b.y,
                        b.w,
                        b.h,
                        SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER
                    ),
                    0
                );
                client_band(h)
            };
            assert_ne!(SetWindowSubclass(h, Some(titleless), 0x4e4251, 0), 0);
            assert_eq!(
                position(),
                Some(Band {
                    y: b.y + 8,
                    h: b.h - 8,
                    ..b
                })
            );
            assert!(install_subclass(h));
            assert_eq!(position(), Some(b));
            assert_eq!(IsWindowVisible(h), 0);
        }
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
