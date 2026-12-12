//! Geometry of the existing AppBar HWND, in client pixels. A popup-only presenter
//! must never turn a closed popup or a reversed/offscreen rect into a hit surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BoxPx(pub i32, pub i32, pub i32, pub i32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Region {
    pub strip: BoxPx,
    pub popup: Option<BoxPx>,
}

pub(super) fn geometry(
    w: i32,
    h: i32,
    strip_h: i32,
    popup_only: bool,
    rect: Option<BoxPx>,
) -> Option<Region> {
    if w <= 0 || h < strip_h || strip_h <= 0 {
        return None;
    }
    let strip = BoxPx(0, 0, w, if popup_only { 0 } else { strip_h });
    let popup = if let Some(BoxPx(left, top, right, bottom)) = rect {
        let left = left.max(0);
        let top = top.max(if popup_only { strip_h } else { 0 });
        let right = right.min(w);
        let bottom = bottom.min(h);
        // CreateRectRgn normalizes inverted coordinates. Reject instead of
        // manufacturing a fresh hit area from an entirely disjoint rectangle.
        if left >= right || top >= bottom {
            return None;
        }
        Some(BoxPx(left, top, right, bottom))
    } else {
        None
    };
    Some(Region { strip, popup })
}

/// 1/64-DIP geometry from the popup page only; other AppBar IPC stays in DIPs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LayoutRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
impl LayoutRect {
    pub fn parse(raw: &str) -> Option<Self> {
        const MAX: i32 = 16384 * 64;
        let mut parts = raw.split(',');
        let mut next = || parts.next()?.parse::<i32>().ok();
        let rect = Self {
            x: next()?,
            y: next()?,
            width: next()?,
            height: next()?,
        };
        (parts.next().is_none()
            && (-MAX..=MAX).contains(&rect.x)
            && (-MAX..=MAX).contains(&rect.y)
            && (1..=MAX).contains(&rect.width)
            && (1..=MAX).contains(&rect.height))
        .then_some(rect)
    }
}

/// Fractional physical edges and radius of a popup face. Pre-rounding
/// logical pixels (or snapping top/width separately) clips the final ink at
/// fractional scaling, e.g. a 38-DIP edge at 125% starts at 47.5 physical px.
#[derive(Clone, Copy)]
pub(super) struct PopupFace {
    l: f64,
    t: f64,
    r: f64,
    b: f64,
    radius: f64,
}
impl PopupFace {
    pub(super) fn from_layout(x: i32, y: i32, w: i32, h: i32, dpi: u32) -> Self {
        let scale = f64::from(dpi) / (96. * 64.);
        let edge = |n| f64::from(n) * scale;
        Self {
            l: edge(x),
            t: edge(y),
            r: edge(x + w),
            b: edge(y + h),
            radius: edge((12 * 64).min(w / 2).min(h / 2)),
        }
    }
    /// GPUI 0.2.2's Windows quad shader uses saturate(0.5 - signed_distance)
    /// at pixel centers. ink_bands tests the closest point on each pixel box.
    /// Increasing *only* its radius by 0.5 device px puts those two tests in
    /// the same coordinates: (r+0.5)-(x+1) == r-(x+0.5). The outer bounds
    /// do not grow. A partially covered pixel is kept; a clear tip is not.
    #[cfg(feature = "gpui-panel")]
    pub(super) fn from_quad(w: i32, h: i32, radius_px: f32) -> Option<Self> {
        if !radius_px.is_finite() || radius_px <= 0. || radius_px * 2. > w.min(h) as f32 {
            return None;
        }
        Some(Self {
            l: 0.,
            t: 0.,
            r: f64::from(w),
            b: f64::from(h),
            radius: f64::from(radius_px) + 0.5,
        })
    }
    pub(super) fn bounds(self, ink: bool) -> BoxPx {
        let Self { l, t, r, b, .. } = self;
        if ink {
            BoxPx(l.floor() as _, t.floor() as _, r.ceil() as _, b.ceil() as _)
        } else {
            BoxPx(
                l.round() as _,
                t.round() as _,
                r.round() as _,
                b.round() as _,
            )
        }
    }
    /// The renderer supplies alpha; GDI must not discard pixels partially inside
    /// the curve. For each corner row find its closest approach to the circle
    /// center, emitting exactly the pixels with a positive geometric overlap.
    /// An offscreen popup is intersected, not reshaped. Its center is one band.
    fn ink_bands(self, clip: BoxPx, mut emit: impl FnMut(BoxPx)) {
        let Self { l, t, r, b, radius } = self;
        let mut y = clip.1;
        while y < clip.3 {
            let dy = (t + radius - f64::from(y + 1))
                .max(f64::from(y) - (b - radius))
                .max(0.);
            let inset = radius - (radius * radius - dy * dy).max(0.).sqrt();
            let left = ((l + inset).floor() as i32).max(clip.0);
            let right = ((r - inset).ceil() as i32).min(clip.2);
            let end = if dy == 0. {
                ((b - radius).floor() as i32 + 1).clamp(y + 1, clip.3)
            } else {
                y + 1
            };
            if right > left {
                emit(BoxPx(left, y, right, end));
            }
            y = end;
        }
    }
}

/// 12-DIP border radius, rounded once for the native outline.
pub(super) fn corner_px(dpi: u32) -> i32 {
    ((12 * u64::from(dpi) + 48) / 96) as i32
}

#[cfg(windows)]
pub(super) fn install(hwnd: windows::Win32::Foundation::HWND, r: Region) -> bool {
    install_presenter(hwnd, r, None)
}
#[cfg(windows)]
pub(super) fn install_presenter(
    hwnd: windows::Win32::Foundation::HWND,
    r: Region,
    coverage: Option<PopupFace>,
) -> bool {
    use windows::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, DeleteObject, RGN_ERROR, RGN_OR, SetRectRgn, SetWindowRgn,
    };
    let BoxPx(l, t, rgt, b) = r.strip;
    unsafe {
        let strip = CreateRectRgn(l, t, rgt, b);
        if strip.0.is_null() {
            return false;
        }
        if let Some(BoxPx(l, t, r, b)) = r.popup {
            let pane = if coverage.is_some() {
                CreateRectRgn(0, 0, 0, 0)
            } else {
                CreateRectRgn(l, t, r, b)
            };
            if pane.0.is_null() {
                let _ = DeleteObject(strip.into());
                return false;
            }
            let mut ok = true;
            if let Some(face) = coverage {
                face.ink_bands(BoxPx(l, t, r, b), |BoxPx(l, t, r, b)| {
                    ok = ok
                        && SetRectRgn(pane, l, t, r, b).as_bool()
                        && CombineRgn(Some(strip), Some(strip), Some(pane), RGN_OR) != RGN_ERROR;
                });
            } else {
                ok = CombineRgn(Some(strip), Some(strip), Some(pane), RGN_OR) != RGN_ERROR;
            }
            let _ = DeleteObject(pane.into());
            if !ok {
                let _ = DeleteObject(strip.into());
                return false;
            }
        }
        // On success the window owns the region. On failure it is still ours.
        if SetWindowRgn(hwnd, Some(strip), true) == 0 {
            let _ = DeleteObject(strip.into());
            return false;
        }
        true
    }
}
/// Called on the first fresh mouse press only, not in the pointer polling loop.
#[cfg(windows)]
pub(super) fn contains(hwnd: windows::Win32::Foundation::HWND, x: i32, y: i32) -> Option<bool> {
    use windows::Win32::Graphics::Gdi::{
        CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion, RGN_ERROR,
    };
    unsafe {
        let read = CreateRectRgn(0, 0, 0, 0);
        if read.0.is_null() {
            return None;
        }
        let hit = (GetWindowRgn(hwnd, read) != RGN_ERROR).then(|| PtInRegion(read, x, y).as_bool());
        let _ = DeleteObject(read.into());
        hit
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_popup_only_host_owns_no_pixels_at_each_scale() {
        for edge in [30, 38, 45] {
            assert_eq!(
                geometry(1920, 680, edge, true, None),
                Some(Region {
                    strip: BoxPx(0, 0, 1920, 0),
                    popup: None
                })
            );
            assert_eq!(
                geometry(1920, 680, edge, false, None).unwrap().strip,
                BoxPx(0, 0, 1920, edge)
            );
        }
    }
    #[test]
    fn popup_never_takes_the_native_strip_or_other_windows() {
        let g = geometry(800, 450, 30, true, Some(BoxPx(550, 28, 860, 500))).unwrap();
        assert_eq!(g.popup, Some(BoxPx(550, 30, 800, 450)));
        assert!(geometry(800, 450, 30, true, Some(BoxPx(810, 80, 900, 160))).is_none());
        assert!(geometry(800, 450, 30, true, Some(BoxPx(20, 0, 40, 30))).is_none());
        assert!(geometry(800, 28, 30, true, None).is_none());
    }
    #[test]
    fn gpui_layout_receipt_rejects_invalid_or_extra_fields() {
        assert_eq!(
            LayoutRect::parse("512,2432,15360,5680").unwrap().height,
            5680
        );
        for raw in [
            "1,2,3",
            "1,2,3,4,5",
            "1,2,3,0",
            "1,2,-4,8",
            "-2147483648,2,3,4",
            "1,2147483647,3,4",
            "1,2,3.2,4",
        ] {
            assert_eq!(LayoutRect::parse(raw), None);
        }
    }
    #[test]
    fn gpui_opaque_mask_retains_partial_ink_and_excludes_clear_corners() {
        for dpi in [96, 120, 144] {
            // Deliberately fractional on both axes, and clipped on one side.
            let face =
                PopupFace::from_layout(12 * 64 + 32, 38 * 64, 40 * 64 + 13, 35 * 64 + 37, dpi);
            let BoxPx(l, t, r, b) = face.bounds(true);
            if dpi == 120 {
                assert_eq!((t, face.bounds(false).1), (47, 48));
            }
            for clip in [BoxPx(l, t, r, b), BoxPx(l + 4, t + 1, r - 2, b)] {
                let mut bands = Vec::new();
                face.ink_bands(clip, |span| bands.push(span));
                for y in t - 1..=b {
                    for x in l - 1..=r {
                        let dx = (face.l + face.radius - f64::from(x + 1))
                            .max(f64::from(x) - (face.r - face.radius))
                            .max(0.);
                        let dy = (face.t + face.radius - f64::from(y + 1))
                            .max(f64::from(y) - (face.b - face.radius))
                            .max(0.);
                        let wanted = x >= clip.0
                            && y >= clip.1
                            && x < clip.2
                            && y < clip.3
                            && dx * dx + dy * dy < face.radius * face.radius;
                        let count = bands
                            .iter()
                            .filter(|BoxPx(l, t, r, b)| *l <= x && x < *r && *t <= y && y < *b)
                            .count();
                        assert_eq!(count, usize::from(wanted), "DPI {dpi}, ({x},{y})");
                    }
                }
            }
        }
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn gpui_quad_region_matches_the_shader_at_fractional_scale() {
        for dpi in [96, 110, 120, 144, 168, 192] {
            let dip = |n| (n * dpi + 48) / 96;
            let radius = 16.0 * (dpi as f32 / 96.);
            let r = f64::from(radius);
            for (w, h) in [(244, 190), (350, 430), (308, 254), (150, 100)] {
                let (w, h) = (dip(w), dip(h));
                let face = PopupFace::from_quad(w, h, radius).unwrap();
                assert_eq!(face.bounds(true), BoxPx(0, 0, w, h));
                let mut rows = Vec::new();
                face.ink_bands(face.bounds(true), |span| rows.push(span));
                assert!(rows.len() <= 2 * r.ceil() as usize + 1);
                let mut next = 0;
                for BoxPx(left, top, right, bottom) in rows {
                    assert_eq!(top, next, "gap or overlapping bands");
                    assert!(top < bottom && bottom <= h);
                    next = bottom;
                    for y in top..bottom {
                        for x in 0..w {
                            // Independent of the scan converter: mirror the
                            // shader's pixel-center distance from the quad.
                            let dx = (r - (f64::from(x.min(w - 1 - x)) + 0.5)).max(0.);
                            let dy = (r - (f64::from(y.min(h - 1 - y)) + 0.5)).max(0.);
                            let alpha = (0.5 + r - (dx * dx + dy * dy).sqrt()).clamp(0., 1.);
                            assert_eq!(
                                (left..right).contains(&x),
                                alpha > 0.,
                                "DPI {dpi}, {w}x{h}, ({x},{y}), alpha {alpha}"
                            );
                        }
                    }
                }
                assert_eq!(next, h);
            }
        }
        for radius in [0., -1., f32::NAN, f32::INFINITY, 101.] {
            assert!(PopupFace::from_quad(200, 300, radius).is_none());
        }
        assert!(PopupFace::from_quad(0, 200, 16.).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn gpui_synthetic_hwnd_has_exactly_the_requested_input_region() {
        use windows::{
            Win32::{
                Foundation::HWND,
                Graphics::Gdi::{CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion, RGN_ERROR},
                UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
            },
            core::w,
        };
        // Never show the disposable HWND or register with the shell.
        unsafe {
            let h: HWND = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                800,
                450,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            for (native, pane, strip_hit, popup_hit) in [
                (false, None, true, false),
                (true, None, false, false),
                (true, Some(BoxPx(100, 30, 240, 180)), false, true),
            ] {
                assert!(install(h, geometry(800, 450, 30, native, pane).unwrap()));
                let read = CreateRectRgn(0, 0, 0, 0);
                assert_ne!(GetWindowRgn(h, read), RGN_ERROR);
                for (x, y, expected) in [
                    (100, 15, strip_hit),
                    (160, 80, popup_hit),
                    (10, 80, false),
                    (160, 190, false),
                ] {
                    assert_eq!(PtInRegion(read, x, y).as_bool(), expected);
                }
                let _ = DeleteObject(read.into());
            }
            // Read back the real HRGN with the same function that classifies a
            // fresh outside press. A partially painted edge is inside; transparent
            // corner tips and the surrounding desktop stay outside at all scales.
            for dpi in [96, 120, 144] {
                let face = PopupFace::from_layout(10 * 64, 38 * 64, 240 * 64, 120 * 64, dpi);
                let bounds = face.bounds(true);
                let shape = geometry(800, 450, 30, true, Some(bounds)).unwrap();
                assert!(install_presenter(h, shape, Some(face)));
                let BoxPx(l, t, r, b) = bounds;
                for (x, y, hit) in [
                    (l, t, false),
                    (r - 1, b - 1, false),
                    (l - 1, t + 20, false),
                    (l + corner_px(dpi), t, true),
                    (l + 20, b - 1, true),
                    (r, t + 20, false),
                ] {
                    assert_eq!(contains(h, x, y), Some(hit));
                }
            }
            let _ = DestroyWindow(h);
        }
    }
}
