//! Top bar menus grow inward from the selected tile's lower-right edge.
//! Physical screen coordinates include negative secondary-monitor origins.
pub(super) fn position(
    [x, y]: [i32; 2],
    [w, h]: [i32; 2],
    [left, top, right, bottom]: [i32; 4],
) -> Option<[i32; 2]> {
    if w <= 0 || h <= 0 || w > right - left || h > bottom - top {
        return None;
    }
    Some([(x - w).clamp(left, right - w), y.clamp(top, bottom - h)])
}

#[cfg(test)]
mod gpui_tray_placement_tests {
    use super::*;
    #[test]
    fn different_widths_keep_one_corner_even_when_they_fit_on_the_right() {
        for dpi in [96, 120, 144] {
            let scale = |dip: i32| (dip * dpi + 48) / 96;
            for width in [130, 220, 380] {
                let w = scale(width);
                let [x, y] = position(
                    [scale(900), scale(110)],
                    [w, scale(240)],
                    [0, scale(30), scale(1100), scale(800)],
                )
                .unwrap();
                assert_eq!([x + w, y], [scale(900), scale(110)]);
            }
        }
    }
    #[test]
    fn clamp_at_work_area_edges_without_switching_sides() {
        let work = [-1920, 40, 0, 1000];
        assert_eq!(position([-20, 950], [240, 320], work), Some([-260, 680]));
        assert_eq!(position([-20, 10], [240, 320], work), Some([-260, 40]));
        assert_eq!(position([-1850, 80], [240, 320], work), Some([-1920, 80]));
        assert_eq!(position([0, 0], [80, 120], [0, 0, 100, 100]), None);
    }
}
