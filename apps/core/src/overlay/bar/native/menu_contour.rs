//! Popup silhouette only. The shell edge and the strip are separate HWNDs.
//! A Glass choice does not imply that a refractive backdrop is available.
use super::Band;
use crate::{
    config::PanelBackground,
    overlay::bar::region::{self, BoxPx, PopupFace, Region},
};
use std::sync::LazyLock;
use windows_sys::Win32::{
    Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
    UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOREDIRECTIONBITMAP},
};

// Match Nex's Glass lens, not the 6-DIP interactive row or Windows' fixed
// menu rounding. Pass DIPs to GPUI; convert to device px once for Win32.
pub(super) const RADIUS: f32 = crate::overlay::refraction::CORNER_RADIUS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Contour {
    System,
    Glass,
}
impl Contour {
    pub(super) fn requested(background: PanelBackground) -> Self {
        static PREVIEW: LazyLock<bool> =
            LazyLock::new(|| std::env::var("NEX_GPUI_LIQUID_GLASS_BAR").as_deref() == Ok("1"));
        Self::select(background, *PREVIEW)
    }

    fn select(background: PanelBackground, preview: bool) -> Self {
        if preview && background == PanelBackground::Glass {
            Self::Glass
        } else {
            Self::System
        }
    }

    /// Install before the cloaked popup gets its first frame. Using an HWND
    /// region lets a clear corner pass a press to another process, not merely
    /// to a sibling window on the same UI thread.
    pub(super) fn install(self, hwnd: isize, band: Band) -> Self {
        if self == Self::Glass {
            // The pinned GPUI Windows renderer sets this style only when
            // using its premultiplied DirectComposition swap chain. With
            // direct composition disabled, avoid a black rim and hard clip.
            let styles = unsafe { GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE) } as u32;
            if styles & WS_EX_NOREDIRECTIONBITMAP != 0 && install_mask(hwnd, band) {
                return Self::Glass;
            }
            crate::logging::warn(
                "[nex][bar] Glass popup contour unavailable; using system corners",
            );
        }
        // Non-Glass and unsupported paths retain native system rounding.
        unsafe {
            DwmSetWindowAttribute(
                hwnd as _,
                DWMWA_WINDOW_CORNER_PREFERENCE as _,
                &DWMWCP_ROUND as *const _ as _,
                std::mem::size_of_val(&DWMWCP_ROUND) as u32,
            )
        };
        Self::System
    }
}

fn install_mask(hwnd: isize, band: Band) -> bool {
    let radius = RADIUS * (band.dpi as f32 / 96.);
    let Some(face) = PopupFace::from_quad(band.w, band.h, radius) else {
        return false;
    };
    let shape = Region {
        strip: BoxPx(0, 0, 0, 0),
        popup: Some(face.bounds(true)),
    };
    region::install_presenter(
        windows::Win32::Foundation::HWND(hwnd as _),
        shape,
        Some(face),
    )
}

#[cfg(test)]
mod gpui_glass_popup_tests {
    use super::*;

    #[test]
    fn only_the_opted_in_glass_material_gets_a_custom_contour() {
        use PanelBackground::*;
        for bg in [Black, White, Acrylic, Glass] {
            assert_eq!(Contour::select(bg, false), Contour::System);
            assert_eq!(Contour::select(bg, true) == Contour::Glass, bg == Glass);
        }
        assert_eq!(RADIUS, 16.);
    }

    #[test]
    fn native_popup_mask_admits_partial_ink_but_not_the_clear_tips() {
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
            },
            core::w,
        };
        // No showing, synthetic input, shell registration, or global state.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                800,
                700,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            for dpi in [96, 120, 144] {
                let dip = |n| (n * dpi as i32 + 48) / 96;
                let (width, height) = (dip(308), dip(254));
                let band = Band {
                    x: -1920,
                    y: 42,
                    w: width,
                    h: height,
                    dpi,
                };
                assert_eq!(Contour::Glass.install(hwnd.0 as _, band), Contour::Glass);
                // First top-row pixel with non-zero shader coverage:
                // x + 0.5 > radius - sqrt(2 * radius).
                let r = dip(16) as f64;
                let edge = (r - (2. * r).sqrt() + 0.5).floor() as i32;
                for y in [0, height - 1] {
                    for x in [0, edge - 1, width - edge, width - 1] {
                        assert_eq!(region::contains(hwnd, x, y), Some(false));
                    }
                    for x in [edge, width / 2, width - 1 - edge] {
                        assert_eq!(region::contains(hwnd, x, y), Some(true));
                    }
                }
                assert_eq!(region::contains(hwnd, width, height / 2), Some(false));
            }
            DestroyWindow(hwnd).unwrap();
        }
    }
}
