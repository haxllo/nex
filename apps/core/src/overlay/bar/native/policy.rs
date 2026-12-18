//! Responsive decisions use the AppBar's real DPI, not the primary display.
pub(super) const SIDE_INSET: f32 = 10.;

pub(super) fn supported_width(pixels: i32, dpi: u32) -> bool {
    dpi >= 96 && i64::from(pixels) * 96 >= 680 * i64::from(dpi)
}

pub(super) const TIME_CAP: i32 = 110;
pub(super) const DATE_CAP: i32 = 122;
pub(super) const OUTPUT_CAP: i32 = 168;

pub(super) struct CenterLayout {
    pub date: bool,
    pub long_search: bool,
    pub mic_label: bool,
    pub output_label: bool,
}

// Reserve the larger of both lanes, including the widest time and date,
// charging meter, privacy indicators and direct sound/network targets.
pub(super) fn center_layout(width: i32, dpi: u32) -> CenterLayout {
    let units = i64::from(width) * 96 / i64::from(dpi.max(96));
    CenterLayout {
        date: units >= 1080,
        long_search: units >= 880,
        mic_label: units >= 960,
        output_label: units >= 1260,
    }
}

#[cfg(test)]
mod gpui_bar_layout_tests {
    use super::*;
    #[test]
    fn unsupported_shell_bands_reserve_nothing_instead_of_clipping_controls() {
        for dpi in [96, 120, 144, 192] {
            let edge = 680 * dpi / 96;
            assert!(supported_width(edge, dpi as u32));
            assert!(!supported_width(edge - 1, dpi as u32));
        }
        assert!(!supported_width(1920, 0));
    }

    #[test]
    fn device_changes_never_displace_search() {
        for dpi in [96, 120, 144, 192] {
            for dip in 680..=1920 {
                let layout = center_layout(dip * dpi / 96, dpi as u32);
                let clock = TIME_CAP + 16 + if layout.date { DATE_CAP + 10 } else { 0 };
                let lane = (dip - if layout.long_search { 208 } else { 92 }) / 2 - SIDE_INSET as i32;
                let left = 188 + if layout.mic_label { 72 } else { 0 }
                    + if layout.output_label { OUTPUT_CAP + 11 } else { 0 };
                let right = clock + 146;
                assert!(lane >= left && lane >= right, "{dip} DIP at {dpi} DPI");
            }
            let compact = center_layout(800 * dpi / 96, dpi as u32);
            assert!(!compact.date && !compact.long_search);
            let desktop = center_layout(1280 * dpi / 96, dpi as u32);
            assert!(
                desktop.date && desktop.long_search && desktop.mic_label && desktop.output_label
            );
        }
    }
}
