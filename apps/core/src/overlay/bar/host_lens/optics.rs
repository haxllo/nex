//! Bar-specific (one-dimensional) convex lens: exact identity in the center,
//! continuous piecewise-affine refraction over the top and bottom edges.
#[derive(Debug, Copy, Clone)]
pub(super) struct Segment {
    pub top: f32,
    pub bottom: f32,
    pub scale: f32,
    pub offset: f32,
}
pub(super) fn segments(height: u32, dpi: u32) -> Vec<Segment> {
    let h = height as f32;
    let edge = (6.0 * dpi as f32 / 96.).min(h * 0.25);
    if edge < 1.0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(6);
    // Inverse sample mapping: smooth convex lip, tangent to the unshifted center.
    let sample = |y: f32| y + edge * 0.29 * (1.0 - y / edge).powi(2);
    for i in 0..3 {
        let a = edge * i as f32 / 3.;
        let b = edge * (i + 1) as f32 / 3.;
        let (sa, sb) = (sample(a), sample(b));
        let scale = (b - a) / (sb - sa);
        out.push(Segment {
            top: a,
            bottom: b,
            scale,
            offset: a - scale * sa,
        });
        out.push(Segment {
            top: h - b,
            bottom: h - a,
            scale,
            offset: h - b - scale * (h - sb),
        });
    }
    out
}
/// Pick the lower of the two owned foreground windows regardless of which
/// was last raised (opening a popup can reverse them). Never settle on a
/// foreign window or guess when a window has disappeared.
pub(super) fn lower<T: Copy + Eq>(
    a: T,
    b: Option<T>,
    mut next: impl FnMut(T) -> Option<T>,
) -> Option<T> {
    let Some(b) = b else { return Some(a) };
    if a == b {
        return Some(a);
    }
    let (mut page, mut content) = (Some(a), Some(b));
    for _ in 0..128 {
        page = page.and_then(&mut next);
        if page == Some(b) {
            return Some(b);
        }
        content = content.and_then(&mut next);
        if content == Some(a) {
            return Some(a);
        }
        if page.is_none() && content.is_none() {
            break;
        }
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compositor_lens_has_unmoved_center_and_samples_only_its_own_band() {
        for (h, dpi) in [(30, 96), (38, 120), (45, 144), (60, 192)] {
            let rings = segments(h, dpi);
            assert_eq!(rings.len(), 6);
            let mut prev: Option<f32> = None;
            let g = h as f32;
            for pair in rings.chunks_exact(2) {
                let (t, b) = (pair[0], pair[1]);
                let inverse = |s: Segment, y: f32| (y - s.offset) / s.scale;
                assert!(t.bottom < g / 2. && b.top > g / 2.);
                let (a, z) = (inverse(t, t.top), inverse(t, t.bottom));
                assert!(a > 0. && z > a && z < g / 2.);
                assert!((inverse(b, b.bottom) - (g - a)).abs() < 0.001);
                assert!((inverse(b, b.top) - (g - z)).abs() < 0.001);
                if let Some(end) = prev {
                    assert!((end - a).abs() < 0.001);
                }
                prev = Some(z);
            }
            let last = rings[4];
            assert!(((last.bottom - last.offset) / last.scale - last.bottom).abs() < 0.001);
            assert!(rings[0].offset.abs() > 0.5);
        }
    }
    #[test]
    fn compositor_lens_below_both_even_after_popup_raises_page() {
        let next = |h: u8| (h < 5).then_some(h + 1);
        assert_eq!(lower(1, Some(3), next), Some(3));
        assert_eq!(lower(3, Some(1), next), Some(3));
        assert_eq!(lower(3, None, next), Some(3));
        assert_eq!(lower(1, Some(8), next), None);
    }
    #[test]
    fn no_invalid_affine_graph_for_degenerate_band() {
        assert!(segments(0, 96).is_empty());
        assert!(segments(30, 0).is_empty());
    }
}
