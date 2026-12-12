//! A disposable, non-activating renderer. Only the original BarWindow reserves space.
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DWMWA_CLOAKED, DwmGetWindowAttribute, DwmSetWindowAttribute},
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
    interactive: usize,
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
    if msg == WM_MOUSEACTIVATE && interactive == 0 {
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
    prepare_surface(hwnd, token, b, false)
}

pub(super) fn prepare_popup(hwnd: isize, token: usize, band: Band) -> Result<(), String> {
    prepare_surface(hwnd, token, band, true)
}

fn prepare_surface(hwnd: isize, token: usize, b: Band, interactive: bool) -> Result<(), String> {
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
        let required = WS_EX_TOOLWINDOW | if interactive { 0 } else { WS_EX_NOACTIVATE };
        let forbidden = WS_EX_APPWINDOW | if interactive { WS_EX_NOACTIVATE } else { 0 };
        SetWindowLongPtrW(
            h,
            GWL_EXSTYLE,
            (ex & !(forbidden as isize)) | required as isize,
        );
        let actual_ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        if actual_ex & required as isize != required as isize || actual_ex & forbidden as isize != 0
        {
            return Err("nonactivating tool-window styles rejected".into());
        }
        if !install_subclass(h, interactive) {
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

fn install_subclass(hwnd: HWND, interactive: bool) -> bool {
    unsafe { SetWindowSubclass(hwnd, Some(no_activate), 0x4e4252, interactive as usize) != 0 }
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

/// With no page, the shell owner is exactly the strip, never a popup-sized HWND.
pub(super) fn exact_host(hwnd: HWND) -> Option<Band> {
    from_host(hwnd).filter(|band| client_band(hwnd) == Some(*band))
}
pub(super) fn revealed(hwnd: isize) -> bool {
    let mut cloaked = 1u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd as _,
            DWMWA_CLOAKED as _,
            (&mut cloaked as *mut u32).cast(),
            4,
        ) >= 0
            && cloaked == 0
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
            assert!(install_subclass(h, false));
            assert_eq!(position(), Some(b));
            assert_eq!(IsWindowVisible(h), 0);
        }
    }
}
