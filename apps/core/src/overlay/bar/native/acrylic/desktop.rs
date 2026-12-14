//! Checked Windows 11 Desktop Acrylic, not GPUI's legacy best-effort accent
//! policy. The GPUI swap chain is premultiplied only on the DComp path.
use super::Backdrop;
use windows_sys::Win32::{
    Graphics::Dwm::*,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::MARGINS,
        WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, SPI_GETHIGHCONTRAST, SystemParametersInfoW,
            WS_EX_NOREDIRECTIONBITMAP,
        },
    },
};

pub(super) struct Window(pub(super) isize);
impl Window {
    fn set(&self, attr: i32, value: i32) -> bool {
        unsafe {
            DwmSetWindowAttribute(
                self.0 as _,
                attr as _,
                (&raw const value).cast(),
                size_of::<i32>() as _,
            ) >= 0
        }
    }

    fn read(&self, attr: i32) -> Option<i32> {
        let mut value = 0i32;
        (unsafe {
            DwmGetWindowAttribute(
                self.0 as _,
                attr as _,
                (&raw mut value).cast(),
                size_of::<i32>() as _,
            )
        } >= 0)
            .then_some(value)
    }

    fn has_alpha(&self) -> bool {
        self.0 != 0
            && unsafe { GetWindowLongPtrW(self.0 as _, GWL_EXSTYLE) } as u32
                & WS_EX_NOREDIRECTIONBITMAP
                != 0
    }
}

impl Backdrop for Window {
    fn allowed(&self) -> bool {
        let mut enabled = 0;
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as _,
            ..Default::default()
        };
        self.has_alpha()
            && unsafe {
                DwmIsCompositionEnabled(&mut enabled) >= 0
                    && enabled != 0
                    && SystemParametersInfoW(
                        SPI_GETHIGHCONTRAST,
                        hc.cbSize,
                        (&raw mut hc).cast(),
                        0,
                    ) != 0
                    && hc.dwFlags & HCF_HIGHCONTRASTON == 0
            }
            && crate::overlay::platform::transparency_enabled()
    }

    fn install(&self, dark: bool) -> bool {
        let full = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        (unsafe { DwmExtendFrameIntoClientArea(self.0 as _, &full) } >= 0)
            && self.set(DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark))
            && self.set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW)
    }

    fn matches(&self, dark: bool) -> bool {
        self.has_alpha()
            && self.read(DWMWA_SYSTEMBACKDROP_TYPE) == Some(DWMSBT_TRANSIENTWINDOW)
            && self
                .read(DWMWA_USE_IMMERSIVE_DARK_MODE)
                .is_some_and(|v| (v != 0) == dark)
    }

    fn clear(&self) {
        self.set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE);
        unsafe { DwmExtendFrameIntoClientArea(self.0 as _, &MARGINS::default()) };
    }
}

#[cfg(test)]
mod gpui_acrylic_window_tests {
    use super::*;
    use windows::{Win32::UI::WindowsAndMessaging as wm, core::w};

    #[test]
    fn missing_or_non_composited_hwnd_never_enables_transparency() {
        assert!(!Window(0).allowed());
        assert!(!Window(0).matches(false));
        unsafe {
            // Hidden control, no shell registration, no actual settings changes.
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
            let allowed = Window(h.0 as _).allowed();
            wm::DestroyWindow(h).unwrap();
            assert!(!allowed);
        }
    }
}
