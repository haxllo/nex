//! GPUI's rounded-quad shader samples *pixel centres*. The HWND region only
//! removes the clear exterior for input; it must keep even the faintest
//! fractional coverage. Never use a hard rounded region to draw the edge.
use super::owned_geometry::Rect;
use crate::overlay::refraction::CORNER_RADIUS;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::overlay) struct Contour {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    pub radius: f32,
}

/// GPUI multiplies these logical lengths by its scale at paint, after layout.
pub(super) fn hairline(scale: f32) -> f32 {
    1.0 / scale
}

impl Contour {
    pub fn measured(frame: Rect, client: Rect, dpi: u32) -> Option<Self> {
        let x = client.left.checked_sub(frame.left)?;
        let y = client.top.checked_sub(frame.top)?;
        if dpi == 0
            || x < 0
            || y < 0
            || client.width <= 0
            || client.height <= 0
            || x.checked_add(client.width)? > frame.width
            || y.checked_add(client.height)? > frame.height
        {
            return None;
        }
        let scale = dpi as f32 / 96.;
        Some(Self {
            x,
            y,
            width: client.width,
            height: client.height,
            radius: (CORNER_RADIUS * scale).min(client.width.min(client.height) as f32 / 2.),
        })
    }

    /// Coordinates are window-relative; the origin needn't be the client
    /// origin. The middle is emitted as one band, regardless of panel height.
    pub fn bands(self, mut include: impl FnMut(i32, i32, i32, i32) -> bool) -> bool {
        let mut row = 0;
        let mut push = |inset, top, bottom| {
            include(
                self.x + inset,
                self.y + top,
                self.x + self.width - inset,
                self.y + bottom,
            )
        };
        // WebView kept its hard native region 2 px outside the panel so it
        // could never shave the rounded anti-aliasing; a tight contour region
        // can clip a few corner pixels once the GPU edge curve and the integer
        // region disagree. Keep that same 2 px slack around the supersampled
        // Liquid edge support (~0.69 px outside the contour).
        const SLACK: f32 = 2.0;
        while row < self.height / 2 {
            let dy = (self.radius - (row as f32 + 0.5)).max(0.);
            let limit = self.radius + 0.75 + SLACK;
            let inset = (self.radius + 0.5 - (limit * limit - dy * dy).max(0.).sqrt()).floor() as i32;
            if inset <= 0 {
                break;
            }
            if !push(inset, row, row + 1) || !push(inset, self.height - row - 1, self.height - row)
            {
                return false;
            }
            row += 1;
        }
        push(0, row, self.height - row)
    }
}

/// The region includes every nonzero GPUI edge sample. DWM paints *all* of
/// its client, so also keep Acrylic out of the gap between disjoint faces.
#[cfg(windows)]
pub(in crate::overlay) fn install(
    hwnd: windows_sys::Win32::Foundation::HWND,
    shapes: impl IntoIterator<Item = Contour>,
) -> bool {
    install_bands(hwnd, |push| {
        shapes.into_iter().all(|shape| shape.bands(|l, t, r, b| push(l, t, r, b)))
    })
}

#[cfg(windows)]
pub(in crate::overlay) fn install_bands(
    hwnd: windows_sys::Win32::Foundation::HWND,
    build: impl FnOnce(&mut dyn FnMut(i32, i32, i32, i32) -> bool) -> bool,
) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, RGN_ERROR, RGN_OR, SetRectRgn, SetWindowRgn,
    };
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_null() {
            return false;
        }
        let band = CreateRectRgn(0, 0, 0, 0);
        if !band.is_null() {
            let mut push = |l: i32, t: i32, r: i32, b: i32| {
                SetRectRgn(band, l, t, r, b) != 0
                    && CombineRgn(region, region, band, RGN_OR) != RGN_ERROR
            };
            let built = build(&mut push);
            DeleteObject(band);
            if built && SetWindowRgn(hwnd, region, 1) != 0 {
                return true; // The HWND owns it only on success.
            }
        }
        DeleteObject(region);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_one_pixel_edge_after_roundtrip_even_with_fractional_layout() {
        for dpi in 96..=384 {
            let scale = dpi as f32 / 96.;
            let stroke = hairline(scale) * scale;
            for dip in [60., 186., 417., 557., 679., 760.] {
                // GPUI scales the settled physical viewport back from DIPs.
                // At 175%, for example, 975 / 1.75 * 1.75 can be 975.00006.
                // Check the actual straight-edge shader coverage at both
                // sample centres in the 8-bit composition target, not f32 ==.
                let device = (dip * scale).round();
                let edge = (device / scale) * scale;
                let byte = |alpha: f32| (255. * alpha.clamp(0., 1.)).round() as u8;
                let coverage = |sample| {
                    let outer = byte(0.5 + (edge - sample));
                    let line = byte(0.5 - ((edge - sample) - stroke));
                    (outer, line)
                };
                assert_eq!(coverage(device - 0.5), (255, 255), "dpi={dpi}");
                assert_eq!(coverage(device - 1.5), (255, 0), "dpi={dpi}");
                assert_eq!(coverage(device + 0.5).0, 0, "dpi={dpi}");
            }
        }
    }

    #[test]
    fn gpui_mask_keeps_every_partial_sample_but_no_clear_corner() {
        for dpi in [96, 110, 120, 144, 192] {
            let scale = dpi as f32 / 96.;
            for (w, h) in [(760., 60.), (760., 417.), (760., 557.), (13., 7.)] {
                let width = (w * scale).round() as i32;
                let height = (h * scale).round() as i32;
                let frame = Rect {
                    left: -1700,
                    top: -630,
                    width: width + 16,
                    height: height + 9,
                };
                let client = Rect {
                    left: -1692,
                    top: -629,
                    width,
                    height,
                };
                let mask = Contour::measured(frame, client, dpi).unwrap();
                let mut bands = vec![(0, 0); height as usize];
                assert!(mask.bands(|l, t, r, b| {
                    assert!(
                        l >= 8 && r <= 8 + width && l < r && t >= 1 && b <= 1 + height && t < b
                    );
                    for y in t..b {
                        let line = &mut bands[(y - 1) as usize];
                        assert_eq!(*line, (0, 0));
                        *line = (l - 8, r - 8);
                    }
                    true
                }));
                let radius = (16. * scale).min(width.min(height) as f32 / 2.);
                assert_eq!(mask.radius, radius);
                for (y, &(left, right)) in bands.iter().enumerate() {
                    assert_eq!(left, width - right);
                    let y = y as i32;
                    let dy = (radius - y.min(height - 1 - y) as f32 - 0.5).max(0.);
                    for x in 0..(radius.ceil() as i32 + 2).min(width / 2) {
                        let dx = (radius - x as f32 - 0.5).max(0.);
                        let partial = dx.hypot(dy) < radius + 0.75 + 2.0;
                        assert_eq!(x >= left, partial, "dpi={dpi} ({x},{y})");
                    }
                }
                // The 2 px slack squares off small controls whose radius is
                // comparable to it; the loop above already proved every
                // partial pixel is included in that case.
                if radius > 9.0 {
                    assert!(bands[0].0 > 0);
                }
                assert_eq!(bands[(height / 2) as usize], (0, width));
                assert!(!mask.bands(|_, _, _, _| false));
            }
        }
    }

    #[test]
    fn gpui_unsettled_extents_never_create_a_guessed_mask() {
        let frame = Rect {
            left: 0,
            top: 0,
            width: 760,
            height: 60,
        };
        for client in [
            Rect { left: -1, ..frame },
            Rect { height: 0, ..frame },
            Rect { top: 1, ..frame },
        ] {
            assert_eq!(Contour::measured(frame, client, 96), None);
        }
        assert_eq!(Contour::measured(frame, frame, 0), None);
    }
}
