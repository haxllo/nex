//! A single frame for the independent GPUI launcher across every background.
//! The material can change what fills the face, never who owns its edges.
//! The comparison mirror retains its original frame.
use super::super::{
    Theme,
    owned_contour::{Contour, hairline},
    owned_geometry::Rect,
};
use gpui::{Bounds, Div, canvas, div, prelude::*, px};
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::{
        Dwm::{
            DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
            DwmSetWindowAttribute,
        },
        Gdi::SetWindowRgn,
    },
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, SPI_GETHIGHCONTRAST, SystemParametersInfoW,
            WS_EX_NOREDIRECTIONBITMAP,
        },
    },
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Edge {
    Original,
    System,
    Custom(Contour),
}

thread_local! {
    static EDGE: Cell<Edge> = const { Cell::new(Edge::Original) };
    static DIRTY: Cell<bool> = const { Cell::new(false) };
}

pub(in crate::overlay::gpui_host) fn changed() -> bool {
    // Poll once on the existing visible maintenance tick, even when both
    // change together. No new timer or capture-thread window calls.
    DIRTY.replace(false) | crate::overlay::refraction::launcher::changed()
}

pub(super) fn custom() -> bool {
    matches!(EDGE.get(), Edge::Custom(_))
}

/// The 1-DIP layout inset stays put (e.g. the compact query still has 58
/// DIP). Only the *visible* stroke is one physical pixel. A single quad
/// composites the stroke over the fill, then covers the rounded edge once.
pub(in crate::overlay::gpui_host) fn panel(t: Theme, revealed: bool) -> Div {
    let root = div().size_full().overflow_hidden().border_1();
    if custom() && revealed {
        // The lens body, lighting and antialiased edge are on the lower tree.
        // Painting a second edge here would double its fractional coverage.
        return root;
    }
    match EDGE.get() {
        Edge::Original => root
            .rounded(t.radius)
            .bg(t.panel_surface)
            .border_color(t.border),
        Edge::System => root.bg(t.panel_surface),
        Edge::Custom(shape) => root.relative().child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    // Use the entire viewport, not the canvas's padded layout
                    // bounds: media and power have different content insets.
                    let scale = window.scale_factor();
                    let bounds = super::sheet().map_or_else(
                        || Bounds::new(Default::default(), window.viewport_size()),
                        |s| Bounds::new(gpui::point(px(s.left as f32 / scale), px(s.top as f32 / scale)),
                            gpui::size(px(s.width as f32 / scale), px(s.height as f32 / scale))),
                    );
                    window.paint_quad(gpui::quad(
                        bounds,
                        px(shape.radius / scale),
                        t.panel_surface,
                        px(hairline(scale)),
                        t.border,
                        Default::default(),
                    ));
                },
            )
            .absolute()
            .inset_0(),
        ),
    }
}

pub(super) fn can_morph(hwnd: HWND) -> bool { can_compose(hwnd) }

fn can_compose(hwnd: HWND) -> bool {
    // GPUI 0.2.2 creates a premultiplied composition swap chain only on
    // this path. Its HWND fallback would show solid pixels behind the ramp.
    let styles = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if styles & WS_EX_NOREDIRECTIONBITMAP == 0 {
        return false;
    }
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON == 0
    }
}

fn frame(hwnd: HWND, corners: i32, border: u32) -> bool {
    let set = |attr: i32, value: u32| unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr as u32,
            (&raw const value).cast(),
            size_of::<u32>() as u32,
        ) >= 0
    };
    // Attempt both even on rollback if just one attribute is supported.
    let rounded = set(DWMWA_WINDOW_CORNER_PREFERENCE, corners as u32);
    let line = set(DWMWA_BORDER_COLOR, border);
    rounded && line
}

pub(super) fn apply(hwnd: HWND, outer: Rect, client: Rect, dpi: u32) -> bool {
    let candidate = if can_compose(hwnd) {
        Contour::measured(outer, client, dpi)
    } else {
        None
    };
    commit(hwnd, candidate, frame)
}

fn commit(
    hwnd: HWND,
    candidate: Option<Contour>,
    mut set_frame: impl FnMut(HWND, i32, u32) -> bool,
) -> bool {
    let previous = EDGE.get();
    let mut masked = matches!(previous, Edge::Custom(_));
    if let Some(shape) = candidate {
        // Reuse a matching mask but recheck frame suppression after a
        // composition/theme change even when the viewport stayed put.
        if previous == Edge::Custom(shape) || super::super::owned_contour::install(hwnd, [shape]) {
            masked = true;
            // Setting a region can synchronously recalculate the frame. Set
            // DWM attributes last. If either fails, unwind the whole change.
            if set_frame(hwnd, DWMWCP_DONOTROUND, DWMWA_COLOR_NONE) {
                if previous != Edge::Custom(shape) {
                    EDGE.set(Edge::Custom(shape));
                    DIRTY.set(true);
                }
                if !matches!(previous, Edge::Custom(_)) {
                    crate::logging::info("[gpui] launcher edge=custom stroke=1px radius=16dip");
                }
                return true;
            }
        }
    }
    if masked && unsafe { SetWindowRgn(hwnd, std::ptr::null_mut(), 1) } == 0 {
        // Do not reveal a window clipped to the previous surface's size.
        crate::logging::warn("[gpui] could not clear native launcher mask");
        return false;
    }
    set_frame(hwnd, DWMWCP_ROUND, DWMWA_COLOR_DEFAULT);
    if previous != Edge::System {
        EDGE.set(Edge::System);
        DIRTY.set(true);
        crate::logging::info("[gpui] launcher edge=system (custom edge unavailable)");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::gpui_host::inside_region;
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

    fn hidden_window() -> HWND {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                null_mut(),
                WS_POPUP,
                0,
                0,
                1300,
                1000,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!hwnd.is_null());
        assert!(!can_compose(hwnd)); // absent WS_EX_NOREDIRECTIONBITMAP
        hwnd
    }

    #[test]
    fn gpui_launcher_uses_native_chrome_for_cold_and_live_material_fallback() {
        use crate::config::PanelBackground::{Acrylic, Black, Glass, White};
        use crate::overlay::gpui_host::owned_window as owner;
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

        // Exercise the actual owner placement entry, but never reveal the
        // HWND or make it eligible for capture. This hidden STATIC has no
        // composition chain, so only the native system edge is supported.
        let hwnd = hidden_window();
        let session = owner::Session {
            hwnd: hwnd as isize,
            monitor: 0, // exercise the nearest-monitor recovery path
            desired: 60.,
            shown: 60.,
            motion: None,
            entry: crate::overlay::model::LauncherEntry::Direct,
            reveal: None,
            close: None,
            applied: None,
            sheet: None,
            fade: 1.0,
            shown_at: std::time::Instant::now(),
            retried_at: std::time::Instant::now(),
            retried_failure: false,
            background: None,
        };
        owner::set_capture_excluded(false);
        for initial in [Glass, Acrylic, White, Black] {
            owner::hide();
            EDGE.set(Edge::Original);
            for background in [initial, Black, Glass, Acrylic, White, Glass] {
                owner::request_material(background, false);
                assert!(owner::apply(owner::ACTIVE.get().unwrap_or(session), false));
                let current = owner::ACTIVE.get().unwrap();
                assert_eq!(current.hwnd, session.hwnd);
                assert_eq!(current.background, Some(background));
                assert_eq!(EDGE.get(), Edge::System);
                assert!(!crate::overlay::refraction::launcher::live());
                assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
            }
        }
        owner::hide();
        unsafe { DestroyWindow(hwnd) };
    }

    #[test]
    fn forced_hide_restores_a_disabled_close_owner_only_while_hidden() {
        use crate::overlay::gpui_host::{owned_window as owner, launcher_surface::Face};
        use crate::overlay::model::LauncherEntry;
        use windows_sys::Win32::UI::{
            Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled},
            WindowsAndMessaging::IsWindowVisible,
        };
        let hwnd = hidden_window();
        let rect = Rect { left: 0, top: 0, width: 760, height: 60 };
        let now = std::time::Instant::now();
        unsafe { EnableWindow(hwnd, 0); }
        assert_eq!(unsafe { IsWindowEnabled(hwnd) }, 0);
        owner::ACTIVE.set(Some(owner::Session {
            hwnd: hwnd as isize, monitor: 0, desired: 60., shown: 60.,
            motion: None, entry: LauncherEntry::AppBarSearch, reveal: None,
            close: Some(owner::CloseMotion {
                id: 7, from_client: rect, to_client: rect, from_sheet: rect, to_sheet: rect,
                started: now, duration: std::time::Duration::from_millis(150),
                from_fade: 1.0, face: Face::Solid, policy_revision: 0,
            }),
            applied: Some(rect), sheet: Some(rect), fade: 1.0, shown_at: now, retried_at: now,
            retried_failure: false, background: Some(crate::config::PanelBackground::Black),
        }));
        owner::hide();
        assert!(!owner::is_active());
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        assert_ne!(unsafe { IsWindowEnabled(hwnd) }, 0);
        // A late timer/paint cannot resurrect the retired session.
        owner::advance_close(now + std::time::Duration::from_millis(200));
        assert!(!owner::is_active());
        unsafe { DestroyWindow(hwnd); }
    }

    #[test]
    fn gpui_input_mask_follows_resize_and_rolls_back_on_frame_failure() {
        // A real hidden HWND. Only the DWM setter is faked.
        let hwnd = hidden_window();
        let frame = Rect {
            left: -1500,
            top: 10,
            width: 1300,
            height: 1000,
        };
        for dpi in [96, 120, 144] {
            let dip = |n| (n * dpi as i32 + 48) / 96;
            for height in [60, 417, 186, 60] {
                let client = Rect {
                    left: -1492,
                    top: 11,
                    width: dip(760),
                    height: dip(height),
                };
                let shape = Contour::measured(frame, client, dpi);
                assert!(commit(hwnd, shape, |_, corners, color| {
                    corners == DWMWCP_DONOTROUND && color == DWMWA_COLOR_NONE
                }));
                assert_eq!(EDGE.get(), Edge::Custom(shape.unwrap()));
                for y in [1, client.height] {
                    assert!(!inside_region(hwnd, 8, y));
                    assert!(inside_region(hwnd, 8 + client.width / 2, y));
                    assert!(!inside_region(hwnd, 7 + client.width, y));
                }
                assert!(!inside_region(
                    hwnd,
                    8 + client.width / 2,
                    client.height + 1
                ));
                assert!(inside_region(hwnd, 8, 1 + client.height / 2));
                assert!(!inside_region(hwnd, 7, 1 + client.height / 2));
            }
        }

        // Simulate DWM rejecting our request after the new region is installed.
        let client = Rect {
            width: 760,
            height: 417,
            ..frame
        };
        let mut calls = Vec::new();
        assert!(commit(
            hwnd,
            Contour::measured(frame, client, 96),
            |_, corners, color| {
                calls.push((corners, color));
                false
            }
        ));
        assert_eq!(
            calls,
            [
                (DWMWCP_DONOTROUND, DWMWA_COLOR_NONE),
                (DWMWCP_ROUND, DWMWA_COLOR_DEFAULT)
            ]
        );
        assert_eq!(EDGE.get(), Edge::System);
        assert!(inside_region(hwnd, 0, 0));
        assert!(commit(hwnd, None, |_, _, _| true));
        assert_eq!(EDGE.get(), Edge::System);
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}
