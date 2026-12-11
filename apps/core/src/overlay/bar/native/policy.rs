//! Device-pixel decisions shared by the rendered branch and host-independent tests.
// Resolved --pad-x / --r-sm from style.css (bar.css supplies fallbacks only).
pub(super) const SIDE_INSET: f32 = 16.;
pub(super) const LANE_GAP: f32 = 6.;

#[derive(Debug, PartialEq)]
pub(super) struct Layout {
    pub search: f32,
    pub date: bool,
}
pub(super) fn layout(width: i32, dpi: u32) -> Layout {
    // CSS @media (max-width: 820px), including exactly 820.
    let date = i64::from(width) * 96 > 820 * i64::from(dpi.max(96));
    Layout {
        search: if date { 220. } else { 85. },
        date,
    }
}
pub(super) fn handoff(painted: bool, presenter: bool, open_popup: bool) -> bool {
    painted && presenter && !open_popup
}
/// Equal side lanes keep search at the screen centre. If a locale/update/battery
/// combination cannot fit, prefer the fallback over clipped interactive targets.
pub(super) fn status_fits(viewport: f32, search: f32, content: f32) -> bool {
    content <= (viewport - 2. * (SIDE_INSET + LANE_GAP) - search) * 0.5 + 0.01
}
#[cfg(test)]
mod gpui_bar_layout_tests {
    use super::*;
    #[test]
    fn reference_scales_keep_the_search_and_clock_in_desktop_layout() {
        for (width, dpi) in [(1920, 96), (1920, 120), (1920, 144)] {
            assert_eq!(
                layout(width, dpi),
                Layout {
                    search: 220.,
                    date: true
                }
            );
        }
    }
    #[test]
    fn long_localized_clock_or_update_must_not_hide_a_button() {
        assert!(status_fits(1280., 220., 450.));
        assert!(status_fits(824., 220., 280.));
        assert!(!status_fits(824., 220., 281.));
        assert!(!status_fits(680., 85., 300.));
    }
    #[test]
    fn narrow_breakpoint_is_in_logical_pixels_and_inclusive() {
        for dpi in [96, 120, 144] {
            let limit = 820 * (dpi as i32) / 96;
            assert_eq!(
                layout(limit, dpi),
                Layout {
                    search: 85.,
                    date: false
                }
            );
            assert_eq!(
                layout(limit + 1, dpi),
                Layout {
                    search: 220.,
                    date: true
                }
            );
        }
    }
    #[test]
    fn neither_a_handle_nor_an_existing_popup_is_permission_to_replace_the_strip() {
        for frame in [false, true] {
            for popup_bridge in [false, true] {
                for popup in [false, true] {
                    assert_eq!(
                        handoff(frame, popup_bridge, popup),
                        (frame, popup_bridge, popup) == (true, true, false)
                    );
                }
            }
        }
    }
}
