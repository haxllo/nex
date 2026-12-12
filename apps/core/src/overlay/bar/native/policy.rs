//! Device-pixel decisions shared by the rendered branch and host-independent tests.
// A stable outer inset and equal lanes keep search centered.
pub(super) const SIDE_INSET: f32 = 16.;
pub(super) const LANE_GAP: f32 = 6.;

#[derive(Debug, PartialEq)]
pub(super) struct Layout {
    pub search: f32,
    pub date: bool,
    pub dense: bool,
}
pub(super) fn layout(width: i32, dpi: u32) -> Layout {
    let units = i64::from(width) * 96;
    let dpi = i64::from(dpi.max(96));
    if units <= 820 * dpi {
        Layout {
            search: 96.,
            date: false,
            dense: true,
        }
    } else if units < 1100 * dpi {
        Layout {
            search: 148.,
            date: true,
            dense: true,
        }
    } else {
        Layout {
            search: 184.,
            date: true,
            dense: false,
        }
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
    fn reference_scales_keep_the_full_desktop_groups() {
        for (width, dpi) in [(1920, 96), (1920, 120), (1920, 144)] {
            assert_eq!(
                layout(width, dpi),
                Layout {
                    search: 184.,
                    date: true,
                    dense: false
                }
            );
        }
    }
    #[test]
    fn long_localized_clock_or_update_must_not_hide_a_button() {
        for (width, search) in [(1280., 184.), (824., 148.), (680., 96.)] {
            let lane = (width - 2. * (SIDE_INSET + LANE_GAP) - search) * 0.5;
            assert!(status_fits(width, search, lane));
            assert!(!status_fits(width, search, lane + 1.));
        }
    }
    #[test]
    fn narrow_breakpoint_is_in_logical_pixels_and_inclusive() {
        for dpi in [96, 120, 144] {
            let limit = 820 * (dpi as i32) / 96;
            assert_eq!(
                layout(limit, dpi),
                Layout {
                    search: 96.,
                    date: false,
                    dense: true
                }
            );
            assert_eq!(
                layout(limit + 1, dpi),
                Layout {
                    search: 148.,
                    date: true,
                    dense: true
                }
            );
            assert!(!layout(1100 * dpi as i32 / 96, dpi).dense);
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
