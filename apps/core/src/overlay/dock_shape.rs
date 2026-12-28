//! Shared Dock + right-click menu silhouette.
//!
//! The open menu and the Dock strip are one surface: a single union shape
//! (a wide bottom strip and a centered upper menu) joined by concave
//! fillets. The Win32 hit region, GPUI content path, Acrylic clip, exterior
//! shadow and the Glass shader all read the same geometry from here.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SheetShape {
    Rounded,
    /// A menu and strip joined at the same horizontal center.
    DockUnion { menu_w: u32, strip_w: u32, strip_h: u32 },
    /// Two disjoint capsules on the same baseline. The right-hand one
    /// expands into Quick Settings. All positions are local to the sheet.
    DockIslands {
        strip_x: u32,
        strip_w: u32,
        strip_h: u32,
        box_x: u32,
        box_w: u32,
        box_h: u32,
    },
}

impl SheetShape {
    pub(crate) fn valid(self, w: u32, h: u32) -> bool {
        match self {
            Self::Rounded => true,
            Self::DockUnion { menu_w, strip_w, strip_h } => {
                strip_w != 0 && strip_w <= w && strip_h != 0 && strip_h < h
                    && menu_w != 0 && menu_w <= w
            }
            Self::DockIslands { strip_x, strip_w, strip_h, box_x, box_w, box_h } => {
                strip_w > 0 && strip_h > 0 && strip_h <= h
                    && box_w > 0 && box_h > 0 && box_h <= h
                    && strip_x.checked_add(strip_w).is_some_and(|r| r < box_x)
                    && box_x.checked_add(box_w).is_some_and(|r| r <= w)
            }
        }
    }

    pub(crate) fn is_union(self) -> bool {
        !matches!(self, Self::Rounded)
    }
}

/// Radii that keep the junction connected for every strip/menu width.
/// `outer` is the exposed shoulder corner (menu bottom on a narrow strip,
/// Dock top on a wide strip); `fillet` is the concave join; both share the
/// available half-difference between the two widths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UnionRadii {
    pub menu_bottom: f32,
    pub strip_top: f32,
    pub fillet: f32,
}

pub(crate) fn union_radii(radius: f32, menu_w: f32, strip_w: f32) -> UnionRadii {
    // Split the ledge evenly so neither turn consumes the other's radius.
    let fillet = radius.min((strip_w - menu_w).abs() * 0.25);
    UnionRadii {
        menu_bottom: if menu_w > strip_w { fillet } else { 0.0 },
        strip_top: if strip_w > menu_w { fillet } else { 0.0 },
        fillet,
    }
}

/// Rounded intersection of two perpendicular half planes, negative inside.
fn corner(x: f32, y: f32, r: f32) -> f32 {
    let (a, b) = (x + r, y + r);
    (a.max(0.0).powi(2) + b.max(0.0).powi(2)).sqrt() + a.max(b).min(0.0) - r
}

/// Signed distance to a rounded box with different top and bottom radii.
fn vertical_box(
    p: (f32, f32),
    center: (f32, f32),
    half: (f32, f32),
    r_top: f32,
    r_bottom: f32,
) -> f32 {
    let px = p.0 - center.0;
    let py = p.1 - center.1;
    let r = (if py < 0.0 { r_top } else { r_bottom })
        .min(half.0)
        .min(half.1);
    let qx = px.abs() - (half.0 - r);
    let qy = py.abs() - (half.1 - r);
    if qx > 0.0 && qy > 0.0 {
        (qx * qx + qy * qy).sqrt() - r
    } else {
        qx.max(qy) - r
    }
}

/// Signed distance to the Dock+menu union silhouette, negative inside.
/// Coordinates are device pixels from the window's top-left.
pub(crate) fn union_sdf(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    menu_w: f32,
    strip_w: f32,
    strip_h: f32,
) -> f32 {
    let x = (x - w * 0.5).abs();
    let m = menu_w.min(w) * 0.5;
    let s = strip_w.min(w) * 0.5;
    let r = radius.min(m).min(s).min(h * 0.5);
    if m == s {
        return corner(x - m, (y - h * 0.5).abs() - h * 0.5, r);
    }

    // Orient the step with the narrow end above the wide end. The two
    // caps extend indefinitely towards each other: neither ends at the
    // join. Mirror this construction in UnionDistOnly in glass_ps.hlsl.
    let (y, joint) = if m < s {
        (y, h - strip_h)
    } else {
        (h - y, strip_h)
    };
    let narrow = corner(x - m.min(s), -y, r);
    let wide = corner(x - m.max(s), y - h, r);
    let f = union_radii(r, menu_w, strip_w).fillet;
    let v = y - joint;
    // At the ledge midpoint the inward and outward arcs share a
    // horizontal tangent. Past the turns the opposite side can be nearer.
    if x <= (m + s) * 0.5 {
        wide.max(-corner(-narrow, v, f))
    } else {
        narrow.min(corner(wide, -v, f))
    }
}

/// Signed distance to the strip + growing-box silhouette, negative inside.
/// Sheet-local device pixels from the sheet's top-left. The box morphs up and right while
/// the strip moves out of the way on narrower displays.
pub(crate) fn union_sdf_offset(
    x: f32,
    y: f32,
    strip_x: f32,
    h: f32,
    radius: f32,
    strip_w: f32,
    strip_h: f32,
    box_x: f32,
    box_w: f32,
    box_h: f32,
) -> f32 {
    let strip = vertical_box(
        (x, y),
        (strip_x + strip_w * 0.5, h - strip_h * 0.5),
        (strip_w * 0.5, strip_h * 0.5),
        radius,
        radius,
    );
    if box_w <= 0.0 || box_h <= 0.0 {
        return strip;
    }
    let grow = vertical_box(
        (x, y),
        (box_x + box_w * 0.5, h - box_h * 0.5),
        (box_w * 0.5, box_h * 0.5),
        radius,
        radius,
    );
    strip.min(grow)
}

/// Rightmost inside x for a row, used to build the Win32 input region.
pub(crate) fn union_right_edge(
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    menu_w: f32,
    strip_w: f32,
    strip_h: f32,
) -> f32 {
    if union_sdf(w * 0.5, y, w, h, radius, menu_w, strip_w, strip_h) >= 0.0 {
        return w * 0.5;
    }
    let mut lo = w * 0.5;
    let mut hi = w;
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if union_sdf(mid, y, w, h, radius, menu_w, strip_w, strip_h) < 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// Rounded rectangle interior test used for the Dock when no menu is open.
pub(crate) fn rounded_contains(x: f32, y: f32, w: f32, h: f32, radius: f32) -> bool {
    let r = radius.min(w * 0.5).min(h * 0.5);
    corner(
        (x - w * 0.5).abs() - w * 0.5,
        (y - h * 0.5).abs() - h * 0.5,
        r,
    ) <= 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_hat_union_is_continuous_with_concave_joint() {
        let (w, h, r) = (209.0, 200.0, 16.0);
        let (menu_w, strip_w, strip_h) = (163.0, 209.0, 56.0);
        let mh = h - strip_h;
        for y in 0..200 {
            assert!(union_sdf(w * 0.5, y as f32 + 0.5, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        }
        assert!(union_sdf(205.0, mh - 30.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
        assert!(union_sdf(205.0, mh + 20.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        let corner_x = w * 0.5 + menu_w * 0.5 + 2.0;
        assert!(union_sdf(corner_x, mh + 1.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(corner_x, mh - 15.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
    }

    #[test]
    fn narrow_strip_centers_under_the_fixed_menu_width() {
        let (w, h, r) = (163.0, 180.0, 16.0);
        let (menu_w, strip_w, strip_h) = (163.0, 117.0, 56.0);
        let mh = h - strip_h;
        assert!(union_sdf(w * 0.5, mh - 10.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(w * 0.5, mh + 10.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(10.0, 40.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(10.0, mh + 10.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
        assert!(union_sdf(1.5, mh - 1.5, w, h, r, menu_w, strip_w, strip_h) > 0.0);
        // The concave join stays inside the menu's bottom edge, never a horn.
        let jx = w * 0.5 + strip_w * 0.5 + 1.0;
        assert!(union_sdf(jx, mh + 2.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(w - 1.0, mh - 1.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
    }

    #[test]
    fn almost_equal_widths_stay_connected_with_a_small_shoulder() {
        let (w, h, r) = (171.0, 180.0, 16.0);
        let (menu_w, strip_w, strip_h) = (163.0, 171.0, 56.0);
        let mh = h - strip_h;
        let radii = union_radii(r, menu_w, strip_w);
        assert_eq!(radii.strip_top, 2.0);
        assert_eq!(radii.fillet, 2.0);
        // Both sides of the tiny brim meet the strip without a gap.
        assert!(
            union_sdf(
                w * 0.5 + menu_w * 0.5 - 2.0,
                mh - 1.0,
                w,
                h,
                r,
                menu_w,
                strip_w,
                strip_h
            ) < 0.0
        );
        assert!(
            union_sdf(
                w * 0.5 + menu_w * 0.5 - 2.0,
                mh + 1.0,
                w,
                h,
                r,
                menu_w,
                strip_w,
                strip_h
            ) < 0.0
        );
        assert!(
            union_sdf(
                w * 0.5 + strip_w * 0.5 - 1.0,
                mh - 10.0,
                w,
                h,
                r,
                menu_w,
                strip_w,
                strip_h
            ) > 0.0
        );
    }

    #[test]
    fn offset_union_box_morphs_from_pill_to_panel() {
        for (box_w, box_h) in [(140., 48.), (236., 180.), (384., 360.)] {
            let inside = |x, y| union_sdf_offset(
                x, y, 67., 360., 24., 191., 48., 264., box_w, box_h,
            ) < 0.;
            assert!(inside(160., 336.));
            assert!(!inside(261., 336.));
            assert!(inside(288., 336.));
            assert!(inside(288., 360. - box_h + 1.));
            assert!(!inside(288., 360. - box_h - 1.));
            assert!(!inside(264., 359.));
        }
    }

    #[test]
    fn neck_has_depth_not_an_internal_edge() {
        for strip in [117.0_f32, 163.0, 171.0, 209.0, 301.0] {
            let w = strip.max(163.0);
            for dy in -5..=5 {
                let y = 144.0 + dy as f32;
                let d = union_sdf(w * 0.5, y, w, 200.0, 16.0, 163.0, strip, 56.0);
                assert!(d < -45.0, "strip={strip} y={y} depth={d}");
            }
            let edge = union_right_edge(144.0, w, 200.0, 16.0, 163.0, strip, 56.0);
            let expected =
                w * 0.5 + strip.min(163.0) * 0.5 + union_radii(16.0, 163.0, strip).fillet;
            assert!((edge - expected).abs() < 0.01);
        }
    }
}
