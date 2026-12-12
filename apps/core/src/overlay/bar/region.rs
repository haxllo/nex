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

/// Optical and clickable corners must resolve to identical physical pixels.
pub(super) fn corner_px(dpi: u32) -> i32 {
    ((12 * u64::from(dpi) + 48) / 96) as i32
}

/// A clamped WebView region remains a valid hit surface, but making an
/// unverified or larger rectangle transparent could expose desktop or stale ink.
pub(super) fn exact_popup(
    requested: Option<BoxPx>,
    installed: Region,
    strip_h: i32,
) -> Option<BoxPx> {
    requested
        .filter(|px| Some(*px) == installed.popup && px.1 >= strip_h && px.1 < px.3 && px.0 < px.2)
}

#[cfg(windows)]
pub(super) fn install(hwnd: windows::Win32::Foundation::HWND, r: Region, radius: i32) -> bool {
    use windows::Win32::Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_ERROR, RGN_OR,
        SetWindowRgn,
    };
    let BoxPx(l, t, rgt, b) = r.strip;
    unsafe {
        let strip = CreateRectRgn(l, t, rgt, b);
        if strip.0.is_null() {
            return false;
        }
        if let Some(BoxPx(l, t, r, b)) = r.popup {
            // GDI takes ellipse diameters; CSS uses a 12-DIP radius.
            let d = (radius * 2).clamp(1, (r - l).min(b - t));
            let pane = CreateRoundRectRgn(l, t, r, b, d, d);
            if pane.0.is_null() {
                let _ = DeleteObject(strip.into());
                return false;
            }
            let merged = CombineRgn(Some(strip), Some(strip), Some(pane), RGN_OR);
            let _ = DeleteObject(pane.into());
            if merged == RGN_ERROR {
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
    fn gpui_popup_lens_receipts_require_the_entire_visible_rectangle_at_each_scale() {
        for (dpi, bar, radius) in [(96, 30, 12), (120, 38, 15), (144, 45, 18)] {
            assert_eq!(corner_px(dpi), radius);
            for native in [true, false] {
                for (rect, exact) in [
                    (Some(BoxPx(40, bar + 4, 200, 320)), true),
                    (Some(BoxPx(40, bar - 1, 200, 320)), false),
                    (Some(BoxPx(40, bar, 801, 320)), false),
                    (Some(BoxPx(0, bar, 200, 451)), false),
                    (None, false),
                ] {
                    let shape = geometry(800, 450, bar, native, rect).unwrap();
                    assert_eq!(exact_popup(rect, shape, bar).is_some(), exact);
                }
            }
        }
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
                assert!(install(
                    h,
                    geometry(800, 450, 30, native, pane).unwrap(),
                    12
                ));
                let read = CreateRectRgn(0, 0, 0, 0);
                assert_ne!(GetWindowRgn(h, read), RGN_ERROR);
                for (x, y, expected) in [
                    (100, 15, strip_hit),
                    (160, 80, popup_hit),
                    (10, 80, false),
                    (160, 190, false),
                    (100, 30, false), // clear rounded corner leaves underlying app clickable
                    (112, 32, popup_hit),
                ] {
                    assert_eq!(PtInRegion(read, x, y).as_bool(), expected);
                }
                let _ = DeleteObject(read.into());
            }
            // The separate passive material HWND receives the same rounded
            // outline, but no strip or invisible canvas beyond the menu.
            for dpi in [96, 120, 144] {
                let radius = corner_px(dpi);
                let width = 260 * dpi as i32 / 96;
                let height = 140 * dpi as i32 / 96;
                let shape = Region {
                    strip: BoxPx(0, 0, 0, 0),
                    popup: Some(BoxPx(0, 0, width, height)),
                };
                assert!(install(h, shape, radius));
                let read = CreateRectRgn(0, 0, 0, 0);
                assert_ne!(GetWindowRgn(h, read), RGN_ERROR);
                for (x, y, inside) in [
                    (0, 0, false),
                    (width - 1, 0, false),
                    (width, height / 2, false),
                    (width / 2, height, false),
                    (radius, 2, true),
                    (width / 2, height / 2, true),
                ] {
                    assert_eq!(PtInRegion(read, x, y).as_bool(), inside);
                }
                let _ = DeleteObject(read.into());
            }
            let _ = DestroyWindow(h);
        }
    }
}
