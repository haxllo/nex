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
pub(super) fn handoff(painted: bool, presenter: bool, open_popup: bool) -> bool {
    painted && presenter && !open_popup
}
/// The two nonshrinking runs share all available space. Inspect the last run's
/// actual far edge (including locale/font metrics), not an assumed half-width.
pub(super) fn row_fits(viewport: f32, trailing_edge: f32) -> bool {
    trailing_edge <= viewport - SIDE_INSET + 0.5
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
    #[test]
    fn handoff_requires_both_presenters_and_no_open_popup() {
        for painted in [false, true] {
            for presenter in [false, true] {
                for open in [false, true] {
                    assert_eq!(
                        handoff(painted, presenter, open),
                        painted && presenter && !open
                    );
                }
            }
        }
    }
}
