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

/// The owner window is shared across Home and details. Apply the disjoint
/// input contour outside GPUI's render/update borrow; native hit testing then
/// treats the spaces between floating controls as desktop, not blank buttons.
pub(super) fn post_menu_region(hwnd: isize, home: bool) {
    if hwnd != 0 { unsafe { PostMessageW(hwnd as _,MENU_REGION,usize::from(home),0); } }
}

fn apply_menu_region(hwnd: HWND, home: bool) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{CombineRgn,CreateRectRgn,DeleteObject,RGN_ERROR,RGN_OR,SetRectRgn,SetWindowRgn};
    let Some(band)=client_band(hwnd) else {return false;};
    let tiles=home.then(||super::center::home_tiles(band.w,band.h,band.dpi)).flatten();
    unsafe {
        let Some(tiles)=tiles else {return SetWindowRgn(hwnd,std::ptr::null_mut(),1)!=0;};
        let mut frame=RECT::default();
        if GetWindowRect(hwnd,&mut frame)==0 {return false;}
        let (dx,dy)=(band.x-frame.left,band.y-frame.top);
        let region=CreateRectRgn(0,0,0,0);
        if region.is_null(){return false;}
        let segment=CreateRectRgn(0,0,0,0);
        let mut success=!segment.is_null();
        if success {
            for t in tiles {
                let (x,y,w,h)=(dx+t.x as i32,dy+t.y as i32,t.w as i32,t.h as i32);
                let radius=(f32::from(t.radius)*band.dpi as f32/96.).min(w.min(h) as f32/2.);
                let push=|l,top,r,bottom| SetRectRgn(segment,l,top,r,bottom)!=0
                    && CombineRgn(region,region,segment,RGN_OR)!=RGN_ERROR;
                // Same conservative pixel-centre bands as Launcher/Dock.
                // Keep fractional edge coverage; the optical shader, not the
                // integer region, draws the smooth visible corner.
                let mut row=0;
                while row<h/2 {
                    let d=(radius-row as f32-0.5).max(0.);
                    let limit=radius+0.75+2.;
                    let inset=(radius+0.5-(limit*limit-d*d).max(0.).sqrt()).floor() as i32;
                    if inset<=0 {break;}
                    if !push(x+inset,y+row,x+w-inset,y+row+1)
                        || !push(x+inset,y+h-row-1,x+w-inset,y+h-row){success=false;break;}
                    row+=1;
                }
                if !success || !push(x,y+row,x+w,y+h-row) {success=false;break;}
            }
            DeleteObject(segment);
        }
        if success && SetWindowRgn(hwnd,region,1)!=0 {return true;}
        DeleteObject(region);
        false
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
    if interactive != 0 && msg == MENU_REGION {
        if !apply_menu_region(hwnd,w!=0) {
            crate::logging::warn("[gpui] Control Center input contour unavailable");
            // Never leave a stale Home mask on the detail page.
            unsafe { windows_sys::Win32::Graphics::Gdi::SetWindowRgn(hwnd,std::ptr::null_mut(),1); }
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
