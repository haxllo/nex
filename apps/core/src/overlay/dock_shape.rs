//! Shared Dock + right-click menu silhouette.
//!
//! The open menu and the Dock strip are one surface: a single union shape
//! (a wide bottom strip and a centered upper menu) joined by concave
//! fillets. The Win32 hit region, GPUI content path, Acrylic clip, exterior
//! shadow and the Glass shader all read the same geometry from here.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SheetShape {
    Rounded,
    /// One sheet spanning the full window: a centered menu above a centered
    /// strip, with both `strip_h` and the remaining height as the menu.
    DockUnion {
        menu_w: u32,
        strip_w: u32,
        strip_h: u32,
    },
}

impl SheetShape {
    pub(crate) fn valid(self, w: u32, h: u32) -> bool {
        match self {
            Self::Rounded => true,
            Self::DockUnion { menu_w, strip_w, strip_h } => {
                menu_w != 0
                    && menu_w <= w
                    && strip_w != 0
                    && strip_w <= w
                    && strip_h != 0
                    && strip_h < h
            }
        }
    }

    pub(crate) fn is_union(self) -> bool {
        matches!(self, Self::DockUnion { .. })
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
    let diff = ((strip_w - menu_w).abs() * 0.5).max(0.0);
    if strip_w > menu_w {
        // Split a narrow brim evenly between the exposed shoulder and the
        // concave join so the two curves form one smooth S-bend.
        let strip_top = radius.min(diff * 0.5);
        let fillet = radius.min((diff - strip_top).max(0.0));
        UnionRadii { menu_bottom: 0.0, strip_top, fillet }
    } else if strip_w < menu_w {
        let menu_bottom = radius.min(diff * 0.5);
        let fillet = radius.min((diff - menu_bottom).max(0.0));
        UnionRadii { menu_bottom, strip_top: 0.0, fillet }
    } else {
        UnionRadii { menu_bottom: 0.0, strip_top: 0.0, fillet: 0.0 }
    }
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
    let menu_h = (h - strip_h).max(0.0);
    let r = radius.min(w * 0.5).min(h * 0.5);
    let m = menu_w.min(w) * 0.5;
    let s = strip_w.min(w) * 0.5;
    let radii = union_radii(r, menu_w.min(w), strip_w.min(w));
    // Center coordinates, y down, matching the Glass shader.
    let p = (x - w * 0.5, y - h * 0.5);
    let top = -h * 0.5;
    let joint = top + menu_h;
    let d_menu = vertical_box(
        p,
        (0.0, top + menu_h * 0.5),
        (m, menu_h * 0.5),
        r,
        radii.menu_bottom,
    );
    let sh = (h - menu_h).max(0.0);
    let d_strip = vertical_box(
        p,
        (0.0, joint + sh * 0.5),
        (s, sh * 0.5),
        radii.strip_top,
        r,
    );
    let mut d = d_menu.min(d_strip);
    let f = radii.fillet;
    if f > 0.001 {
        let q = (p.0.abs(), p.1);
        let (corner_x, cy) = if s > m {
            (m, joint - f)
        } else {
            (s, joint + f)
        };
        let center = (corner_x + f, cy);
        let sq_center = (corner_x + f * 0.5, (joint + cy) * 0.5);
        let sq_half = (f * 0.5, f * 0.5);
        let dsq = vertical_box(q, sq_center, sq_half, 0.0, 0.0);
        let dx = q.0 - center.0;
        let dy = q.1 - center.1;
        let dfil = dsq.max(f - (dx * dx + dy * dy).sqrt());
        d = d.min(dfil);
    }
    d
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
pub(crate) fn rounded_contains(
    x: f32, y: f32, w: f32, h: f32, radius: f32,
) -> bool {
    let r = radius.min(w * 0.5).min(h * 0.5);
    let p = (x - w * 0.5, y - h * 0.5);
    vertical_box(p, (0.0, 0.0), (w * 0.5, h * 0.5), r, r) <= 0.0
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
        assert!(union_sdf(w * 0.5 + menu_w * 0.5 - 2.0, mh - 1.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(w * 0.5 + menu_w * 0.5 - 2.0, mh + 1.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(w * 0.5 + strip_w * 0.5 - 1.0, mh - 10.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
    }
}
