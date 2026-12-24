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

/// Signed distance to a rounded box, negative inside, plus outward normal.
fn rounded(p: (f32, f32), center: (f32, f32), half: (f32, f32), radius: f32) -> (f32, (f32, f32)) {
    let px = p.0 - center.0;
    let py = p.1 - center.1;
    let qx = px.abs() - (half.0 - radius);
    let qy = py.abs() - (half.1 - radius);
    let sx = if px >= 0.0 { 1.0 } else { -1.0 };
    let sy = if py >= 0.0 { 1.0 } else { -1.0 };
    if qx > 0.0 && qy > 0.0 {
        let l = (qx * qx + qy * qy).sqrt();
        (l - radius, (qx / l * sx, qy / l * sy))
    } else if qx > qy {
        (qx - radius, (sx, 0.0))
    } else {
        (qy - radius, (0.0, sy))
    }
}

fn distance_only(p: (f32, f32), center: (f32, f32), half: (f32, f32), radius: f32) -> f32 {
    rounded(p, center, half, radius).0
}

/// Exact row-wise interior helper for the union silhouette.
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
    // Center coordinates, y down, matching the Glass shader.
    let p = (x - w * 0.5, y - h * 0.5);
    let top = -h * 0.5;
    let joint = top + menu_h;
    let menu_center = (0.0, top + menu_h * 0.5);
    let menu_half = (m, menu_h * 0.5);
    let mut d = distance_only(p, menu_center, menu_half, r);
    if s >= m {
        let body_top = top + r.min(menu_h);
        let bh = (joint - body_top).max(0.0);
        if bh > 0.0 {
            d = d.min(distance_only(p, (0.0, body_top + bh * 0.5), (m, bh * 0.5), 0.0));
        }
    }
    let sh = (h - menu_h).max(0.0);
    let strip_center = (0.0, joint + sh * 0.5);
    let strip_half = (s, sh * 0.5);
    let mut ds = distance_only(p, strip_center, strip_half, r);
    if s <= m {
        let body_bottom = joint + sh - r.min(sh);
        let bh = (body_bottom - joint).max(0.0);
        if bh > 0.0 {
            ds = ds.min(distance_only(p, (0.0, joint + bh * 0.5), (s, bh * 0.5), 0.0));
        }
    }
    d = d.min(ds);
    let diff = (s - m).abs();
    if diff > 0.001 {
        let f = r.min(diff);
        if f > 0.001 {
            let corner_x = s.min(m);
            let cy = if s > m { joint - f } else { joint + f };
            let q = (p.0.abs(), p.1);
            let center = (corner_x + f, cy);
            let sq_center = (corner_x + f * 0.5, (joint + cy) * 0.5);
            let sq_half = (f * 0.5, f * 0.5);
            let dsq = distance_only(q, sq_center, sq_half, 0.0);
            let dx = q.0 - center.0;
            let dy = q.1 - center.1;
            let dfil = dsq.max(f - (dx * dx + dy * dy).sqrt());
            d = d.min(dfil);
        }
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
    let (d, _) = rounded(p, (0.0, 0.0), (w * 0.5, h * 0.5), r);
    d <= 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_hat_union_is_continuous_with_concave_joint() {
        let (w, h, r) = (209.0, 200.0, 16.0);
        let (menu_w, strip_w, strip_h) = (163.0, 209.0, 56.0);
        let mh = h - strip_h;
        // Center spine is solid from top to bottom (no gap).
        for y in 0..200 {
            assert!(union_sdf(w * 0.5, y as f32 + 0.5, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        }
        // Above the joint, outside the menu but inside the wider strip width is
        // empty; the concave fillet adds only near the junction.
        assert!(union_sdf(205.0, mh - 30.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
        // At the strip side of the joint it is solid.
        assert!(union_sdf(205.0, mh + 20.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        // The fillet is solid at the corner and open above it.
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
        assert!(union_sdf(10.0, mh - 10.0, w, h, r, menu_w, strip_w, strip_h) < 0.0);
        assert!(union_sdf(10.0, mh + 10.0, w, h, r, menu_w, strip_w, strip_h) > 0.0);
        // The overhanging menu underside has rounded bottom corners.
        assert!(union_sdf(1.5, mh - 1.5, w, h, r, menu_w, strip_w, strip_h) > 0.0);
    }
}
