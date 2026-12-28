//! Physical pixels only. The monitor and the measured client can both have
//! negative virtual-screen coordinates; the texture never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::overlay::refraction) struct Crop {
    pub display: (u32, u32),
    pub panel: (u32, u32),
    pub left: u32,
    pub top: u32,
    pub pad: u32,
}

impl Crop {
    pub(in crate::overlay::refraction) fn measure(
        (left, top, right, bottom): (i32, i32, i32, i32),
        (x, y, w, h): (i32, i32, i32, i32),
        desired_pad: u32,
    ) -> Option<Self> {
        let width = u32::try_from(right.checked_sub(left)?).ok()?;
        let height = u32::try_from(bottom.checked_sub(top)?).ok()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        let x = u32::try_from(x.checked_sub(left)?).ok()?;
        let y = u32::try_from(y.checked_sub(top)?).ok()?;
        let panel = (w as u32, h as u32);
        // The shader expects symmetrical padding. Shrink it rather than
        // moving the desktop, inventing black pixels or crossing outputs.
        let pad = desired_pad
            .min(x)
            .min(y)
            .min(width.checked_sub(x.checked_add(panel.0)?)?)
            .min(height.checked_sub(y.checked_add(panel.1)?)?);
        Some(Self {
            display: (width, height),
            panel,
            left: x - pad,
            top: y - pad,
            pad,
        })
    }

    pub(in crate::overlay::refraction) fn size(self) -> (u32, u32) {
        (self.panel.0 + 2 * self.pad, self.panel.1 + 2 * self.pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_monitor_origin_and_bottom_gap_never_shift_the_lens() {
        let display = (-1920, -102, 0, 978);
        for dpi in [96, 120, 144] {
            for height in [60, 186, 417, 557] {
                let pixel = |dip: i32| (dip * dpi + 48) / 96;
                let w = pixel(760);
                let h = pixel(height).min(1080 - 270 - pixel(16));
                let x = -1920 + (1920 - w) / 2;
                let y = -102 + 270;
                let crop = Crop::measure(display, (x, y, w, h), 58).unwrap();
                assert_eq!(crop.display, (1920, 1080));
                assert_eq!(crop.panel, (w as u32, h as u32));
                assert_eq!(crop.left + crop.pad, (x + 1920) as u32);
                assert_eq!(crop.top + crop.pad, (y + 102) as u32);
                assert!(crop.left + crop.size().0 <= 1920 && crop.top + crop.size().1 <= 1080);
            }
        }
    }

    #[test]
    fn empty_partial_and_overflowing_clients_are_not_sources() {
        let d = (0, 0, 760, 420);
        assert_eq!(Crop::measure(d, d, 58).unwrap().pad, 0);
        for c in [
            (0, 0, 0, 1),
            (0, -1, 700, 60),
            (2, 0, 760, 60),
            (0, 1, 760, 420),
            (i32::MAX, 0, i32::MAX, 60),
        ] {
            assert!(Crop::measure(d, c, 58).is_none());
        }
        assert!(Crop::measure((i32::MIN, 0, 5, 100), d, 58).is_none());
    }
}
