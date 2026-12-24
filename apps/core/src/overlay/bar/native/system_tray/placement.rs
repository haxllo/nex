//! Physical coordinates throughout, including monitors left of the primary.
pub(super) fn position(
    [x, y]: [i32; 2],
    [w, h]: [i32; 2],
    [left, top, right, bottom]: [i32; 4],
) -> Option<[i32; 2]> {
    if w <= 0 || h <= 0 || w > right - left || h > bottom - top {
        return None;
    }
    let x = if x + w > right { x - w } else { x };
    let y = if y + h > bottom { y - h } else { y };
    Some([x.clamp(left, right - w), y.clamp(top, bottom - h)])
}
#[test]
fn context_menu_flips_at_edges_and_respects_reserved_work_area() {
    assert_eq!(
        position([500, 70], [240, 320], [0, 40, 1920, 1000]),
        Some([500, 70])
    );
    assert_eq!(
        position([-20, 950], [240, 320], [-1920, 40, 0, 1000]),
        Some([-260, 630])
    );
    assert_eq!(
        position([-20, 10], [240, 320], [-1920, 40, 0, 1000]),
        Some([-260, 40])
    );
    assert_eq!(position([0, 0], [80, 120], [0, 0, 100, 100]), None);
}
