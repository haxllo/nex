//! Responsive decisions use the AppBar's real DPI, not the primary display.
pub(super) const SIDE_INSET: f32 = 10.;

#[derive(Debug, PartialEq)]
pub(super) struct Layout {
    pub date: bool,
    pub version: bool,
}
pub(super) fn layout(width: i32, dpi: u32) -> Layout {
    let units = i64::from(width) * 96;
    let dpi = i64::from(dpi.max(96));
    Layout {
        date: units > 820 * dpi,
        version: units >= 1100 * dpi,
    }
}
/// The two nonshrinking runs share all available space. Inspect the last run's
/// actual far edge (including locale/font metrics), not an assumed half-width.
pub(super) fn row_fits(viewport: f32, trailing_edge: f32) -> bool {
    trailing_edge <= viewport - SIDE_INSET + 0.5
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

// Bound each lane against the widest clock (110 time + 122 date + 26
// padding/gap). Expensive labels only appear once the busier right lane
// can also hold both privacy symbols and a charging 100% battery.
pub(super) fn center_layout(width: i32, dpi: u32) -> CenterLayout {
    let units = i64::from(width) * 96 / i64::from(dpi.max(96));
    CenterLayout {
        date: units >= 880,
        long_search: units >= 880,
        mic_label: units >= 960,
        output_label: units >= 1260,
    }
}

#[cfg(test)]
mod gpui_bar_layout_tests {
    use super::*;
    #[test]
    fn topbar_does_not_waste_half_the_screen_on_an_empty_search_lane() {
        assert!(row_fits(680., 663.));
        assert!(!row_fits(680., 688.));
        assert!(row_fits(1280., 1270.25));
        assert!(!row_fits(1280., 1271.));
    }
    #[test]
    fn control_center_side_lanes_never_displace_the_clock() {
        for dpi in [96, 120, 144, 192] {
            for dip in 680..=1920 {
                let layout = center_layout(dip * dpi / 96, dpi as u32);
                let clock = TIME_CAP + 16 + if layout.date { DATE_CAP + 10 } else { 0 };
                let lane = (dip - clock) / 2 - SIDE_INSET as i32;
                let left = if layout.long_search { 285 } else { 190 };
                // Includes the 11-DIP extra gap used with the output label.
                let right = 235
                    + if layout.mic_label { 72 } else { 0 }
                    + if layout.output_label {
                        OUTPUT_CAP + 11
                    } else {
                        0
                    };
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

    #[test]
    fn remove_only_optional_text_at_actual_monitor_dpi() {
        for dpi in [96, 120, 144] {
            let bound = 820 * dpi / 96;
            assert!(!layout(bound as i32, dpi).date);
            assert!(layout(bound as i32 + 1, dpi).date);
            let wide = 1100 * dpi / 96;
            assert!(!layout(wide as i32 - 1, dpi).version);
            assert!(layout(wide as i32, dpi).version);
            assert_eq!(
                layout(1920, dpi),
                Layout {
                    date: true,
                    version: true
                }
            );
        }
    }
}
