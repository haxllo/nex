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

const MENU_REGION: u32 = WM_APP + 0x3bb;

use crate::overlay::gpui_host::{
    owned_contour::{Contour, install},
    owned_geometry::{Rect as Clip, mix_rect},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Mask {
    pub home: bool,
    pub bounds: Clip,
    pub origin: Option<usize>,
    pub progress: u16,
}

// SetWindowRgn can synchronously re-enter GPUI. Publish only the newest
// sample and consume it outside the render borrow, on this HWND's thread.
thread_local! {
    static PENDING: std::cell::Cell<Option<(isize, usize, Mask)>> = const { std::cell::Cell::new(None) };
}

pub(super) fn post_menu_region(hwnd: isize, token: usize, mask: Mask) {
    if !owned(hwnd, token) {
        return;
    }
    let old = PENDING.replace(Some((hwnd, token, mask)));
    if !old.is_some_and(|(h, t, _)| (h, t) == (hwnd, token))
        && unsafe { PostMessageW(hwnd as _, MENU_REGION, token, 0) } == 0
    {
        PENDING.set(None);
    }
}

fn apply_menu_region(hwnd: HWND, mask: Mask) -> bool {
    let Some(band) = client_band(hwnd) else {
        return false;
    };
    let mut frame = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut frame) } == 0 {
        return false;
    }
    let frame = Clip {
        left: frame.left,
        top: frame.top,
        width: frame.right - frame.left,
        height: frame.bottom - frame.top,
    };
    let shape = |mut local: Clip, radius: f32| {
        local.left += band.x;
        local.top += band.y;
        let mut contour = Contour::measured(frame, local, band.dpi)?;
        contour.radius =
            (radius * band.dpi as f32 / 96.).min(local.width.min(local.height) as f32 / 2.);
        Some(contour)
    };
    if !mask.home {
        return shape(mask.bounds, 23.).is_some_and(|c| install(hwnd, [c]));
    }
    let Some(tiles) = super::center::home_tiles(band.w, band.h, band.dpi) else {
        return false;
    };
    let mut shapes = Vec::with_capacity(tiles.len());
    for (index, tile) in tiles.into_iter().enumerate() {
        let target = tile.bounds();
        let clip = home_clip(index, target, mask.origin, f32::from(mask.progress) / 1000.);
        let Some(c) = shape(clip, tile.radius as f32) else {
            return false;
        };
        shapes.push(c);
    }
    install(hwnd, shapes)
}

// Keep the returning control at its full size. Reveal its siblings in
// place so no shortcut ever crosses a transparent desktop gap.
fn home_clip(index: usize, target: Clip, origin: Option<usize>, t: f32) -> Clip {
    if origin == Some(index) {
        return target;
    }
    let dx = target.width / 9;
    let dy = target.height / 9;
    mix_rect(
        Clip {
            left: target.left + dx,
            top: target.top + dy,
            width: target.width - 2 * dx,
            height: target.height - 2 * dy,
        },
        target,
        t,
    )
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
    if interactive != 0 && msg == MENU_REGION {
        let Some((owner, token, mask)) = PENDING.get() else {
            return 0;
        };
        if owner != hwnd as isize || token != w || !owned(owner, token) {
            return 0;
        }
        PENDING.set(None);
        if !apply_menu_region(hwnd, mask) {
            crate::logging::warn("[gpui] Control Center input contour unavailable");
            // Never leave a stale Home mask on the detail page.
            unsafe {
                windows_sys::Win32::Graphics::Gdi::SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
            }
        }
        return 0;
    }
    // Listen only on the permanent strip, not again for every popup.
    // SPI_SETWORKAREA includes our own shell reservation; it is not a
    // material switch. Never call DWM or read the registry inside this proc.
    if interactive == 0
        && ((msg == WM_SETTINGCHANGE && w != SPI_SETWORKAREA as usize)
            || matches!(
                msg,
                WM_DWMCOMPOSITIONCHANGED | WM_THEMECHANGED | WM_DISPLAYCHANGE
            ))
    {
        super::acrylic::invalidate();
    }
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
    let band = client_band(hwnd)?;
    (super::policy::supported_width(band.w, band.dpi)
        && band.h == super::super::bar_height_px(band.dpi))
    .then_some(band)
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

#[cfg(test)]
mod gpui_appbar_mask_tests {
    use super::*;

    #[test]
    fn every_reveal_sample_respects_gaps_and_the_return_target() {
        for dpi in [96, 120, 144, 192] {
            let tiles =
                super::super::center::home_tiles(300 * dpi / 96, 355 * dpi / 96, dpi as u32)
                    .unwrap();
            for (i, tile) in tiles.into_iter().enumerate() {
                let target = tile.bounds();
                for t in [0., 0.1, 0.5, 0.95, 1.] {
                    let rect = home_clip(i, target, Some(3), t);
                    assert!(rect.left >= target.left && rect.top >= target.top);
                    assert!(rect.left + rect.width <= target.left + target.width);
                    assert!(rect.top + rect.height <= target.top + target.height);
                    if t == 1. || i == 3 {
                        assert_eq!(rect, target);
                    }
                }
            }
        }
    }
}
