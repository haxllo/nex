//! Per-view Windows Acrylic. The material choice is shared, never the HWND,
//! receipt, palette or lifetime. A failed request paints the normal solid face.
mod frost;
mod layer;
mod shadow;

pub(super) fn cloak_shadow(raw: isize, on: bool) { shadow::cloak(raw, on); }

pub(super) fn is_ambient_shadow(owner: isize, candidate: isize) -> bool { shadow::is_attached(owner, candidate) }

use crate::config::PanelBackground;
use super::refraction::live::MAX_SHEETS;
use crate::overlay::{bar::native::set_desktop_acrylic, gpui_theme::ThemeMode};
use gpui::{Context, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A physical-pixel outline for rounded clients without an existing edge.
pub(super) fn outline(radius_dip: f32) -> impl gpui::IntoElement {
    use gpui::{Bounds, canvas, prelude::*, px};
    canvas(|_, _, _| (), move |_, _, window, _| {
        let b = Bounds::new(Default::default(), window.viewport_size());
        window.paint_quad(gpui::quad(
            b, px(radius_dip), gpui::rgba(0), px(1. / window.scale_factor()),
            super::gpui_theme::Theme::acrylic_edge(), Default::default(),
        ));
    }).absolute().inset_0()
}

static POLICY: AtomicUsize = AtomicUsize::new(0);

/// Only the host advances this generation. No registry or DWM calls from a
/// window proc; notifications are delivered on the existing view queues.
pub(super) fn invalidate() {
    POLICY.fetch_add(1, Ordering::Relaxed);
}

pub(super) fn revision() -> usize {
    POLICY.load(Ordering::Relaxed)
}

pub(super) trait Client: Sized + 'static {
    const ROLE: &'static str;

    fn surface(&mut self) -> &mut Surface;

    fn style(&self) -> (PanelBackground, ThemeMode);

    const NATIVE_FRAME: bool = false;

    fn layout(&self, window: &Window, raw: isize) -> Layout {
        Layout::single(window, raw, 16)
    }

    fn material_policy(&self) -> usize { revision() }

    fn request(&self, window: &Window) -> Request {
        let (panel, mode) = self.style();
        let hwnd = match HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) {
            Some(RawWindowHandle::Win32(win)) => Some(win.hwnd.get()),
            _ => None,
        };
        let mut request = Request::new(hwnd, panel, mode);
        if !Self::NATIVE_FRAME {
            request.layout = if request.dark.is_some() {
                self.layout(window, request.hwnd)
            } else {
                Layout::Waiting
            };
        }
        if request.dark.is_some() {
            request.policy = self.material_policy();
        }
        request
    }

    /// Paint the cover first. A quick A → B → A cannot let the old callback
    /// open a hole in a new scene, and a destroyed view cannot install material.
    fn draw_acrylic(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let request = self.request(window);
        let surface = self.surface();
        let started = surface.begin(request);
        let callback = started.or_else(|| surface.pending.then_some(surface.ticket));
        if let Some(ticket) = callback {
            let weak = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let current = view.request(window);
                    if view.surface().present(ticket, current, started.is_some(), Self::ROLE) {
                        cx.notify();
                    }
                });
            });
            window.request_animation_frame();
        }
        self.surface().live()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    NativeFrame,
    // Do not substitute an HWND-wide DWM effect while geometry settles.
    Waiting,
    Overlay(Geometry),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sheet {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
    pub(super) radius_dip: u16,
    pub(super) shape: crate::overlay::dock_shape::SheetShape,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Geometry {
    w: i32,
    h: i32,
    dpi: u32,
    sheets: [Option<Sheet>; MAX_SHEETS],
}
impl Geometry {
    fn new(w: i32, h: i32, dpi: u32, a: Sheet, b: Option<Sheet>) -> Option<Self> {
        let mut sheets = [None; MAX_SHEETS];
        sheets[0] = Some(a);
        sheets[1] = b;
        Self::many(w, h, dpi, sheets)
    }
    fn many(w: i32, h: i32, dpi: u32, sheets: [Option<Sheet>; MAX_SHEETS]) -> Option<Self> {
        let inside = |s: Sheet| s.x >= 0 && s.y >= 0 && s.w > 0 && s.h > 0
            && s.x.checked_add(s.w).is_some_and(|right| right <= w)
            && s.y.checked_add(s.h).is_some_and(|bottom| bottom <= h)
            && s.shape.valid(s.w as u32, s.h as u32);
        if dpi == 0 || sheets[0].is_none() { return None; }
        for (i, a) in sheets.iter().enumerate().filter_map(|(i,s)| s.map(|s|(i,s))) {
            if !inside(a) || sheets[..i].iter().flatten().any(|b|
                !(a.y + a.h <= b.y || b.y + b.h <= a.y || a.x + a.w <= b.x || b.x + b.w <= a.x)) {
                return None;
            }
        }
        Some(Self { w,h,dpi,sheets })
    }
    fn size(self) -> (i32, i32) { (self.w, self.h) }
    fn dpi(self) -> u32 { self.dpi }
    fn sheets(self) -> impl Iterator<Item = Sheet> { self.sheets.into_iter().flatten() }
}
impl Layout {
    /// Bind GPUI viewport and actual physical client size, including DPI.
    /// No cached clip keyed only by HWND; it would survive compact→results.
    pub(super) fn measured(window: &Window, raw: isize) -> Option<(i32, i32, u32)> {
        use windows_sys::Win32::{Foundation::RECT, UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect}};
        let mut rect = RECT::default();
        let dpi = unsafe { GetDpiForWindow(raw as _) };
        let vp = window.viewport_size();
        let scale = window.scale_factor();
        let px = |n: gpui::Pixels| (f32::from(n) * scale).round() as i32;
        (dpi != 0 && unsafe { GetClientRect(raw as _, &mut rect) } != 0
            && (rect.right, rect.bottom, dpi) == (px(vp.width), px(vp.height), (96. * scale).round() as u32))
            .then_some((rect.right, rect.bottom, dpi))
    }
    pub(super) fn single(window: &Window, raw: isize, radius_dip: u16) -> Self {
        let Some((w, h, dpi)) = Self::measured(window, raw) else { return Self::Waiting };
        Self::sheets(w, h, dpi, Sheet { x: 0, y: 0, w, h, radius_dip, shape: crate::overlay::dock_shape::SheetShape::Rounded }, None)
    }
    pub(super) fn sheets(w: i32, h: i32, dpi: u32, a: Sheet, b: Option<Sheet>) -> Self {
        Geometry::new(w, h, dpi, a, b).map_or(Self::Waiting, Self::Overlay)
    }
    pub(super) fn many(w: i32, h: i32, dpi: u32, sheets: [Option<Sheet>; MAX_SHEETS]) -> Self {
        Geometry::many(w,h,dpi,sheets).map_or(Self::Waiting, Self::Overlay)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    hwnd: isize,
    policy: usize,
    // None = solid. Glass is a different renderer, not an alias for Acrylic.
    dark: Option<bool>,
    layout: Layout,
}

impl Request {
    pub(super) fn new(hwnd: Option<isize>, panel: PanelBackground, mode: ThemeMode) -> Self {
        Self {
            hwnd: hwnd.unwrap_or_default(),
            policy: 0,
            dark: (panel == PanelBackground::Acrylic).then_some(mode == ThemeMode::Dark),
            layout: Layout::NativeFrame,
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_layout(self, layout: Layout) -> Self {
        Self { layout, ..self }
    }

    pub(super) fn apply(self, role: &str) -> bool {
        let live = self.hwnd != 0 && set_desktop_acrylic(self.hwnd, self.dark);
        if self.dark.is_some() {
            if live {
                crate::logging::info(&format!("[gpui] {role}: DWM Desktop Acrylic accepted"));
            } else {
                crate::logging::info(&format!("[gpui] {role}: Acrylic unavailable; using solid surface"));
            }
        }
        live
    }
}

#[derive(Default)]
pub(super) struct Surface {
    target: Option<Request>,
    ticket: u64,
    live: bool,
    pending: bool,
    layer: Option<layer::Layer>,
    shadow: Option<shadow::Shadow>,
}

/// The request only moved within the same window, polarity and policy.
/// Such a change may hold its clip until the next commit instead of asking
/// for a fresh solid cover.
fn geometry_only(previous: Option<Request>, next: Request) -> bool {
    previous.is_some_and(|p| {
        p.hwnd == next.hwnd && p.dark == next.dark && p.policy == next.policy && p.layout != next.layout
    })
}

impl Surface {
    /// This HWND is still hidden and has no previous transparent content.
    pub(super) fn open(request: Request, apply: impl FnOnce(Request) -> bool) -> Self {
        Self {
            target: Some(request),
            ticket: 0,
            live: request.dark.is_some() && apply(request),
            ..Default::default()
        }
    }

    pub(super) fn invalidate(&mut self) {
        if self.target.is_some_and(|r| r.dark.is_some()) {
            self.target = None;
            self.live = false;
            self.pending = false;
            self.ticket = self.ticket.wrapping_add(1);
        }
    }

    pub(super) fn live(&self) -> bool {
        self.live
    }

    pub(super) fn has_layer(&self) -> bool { self.layer.is_some() }

    /// Render solid pixels now. Changing DWM before this draw has presented
    /// could reveal the desktop through the previous swap-chain frame.
    pub(super) fn begin(&mut self, request: Request) -> Option<u64> {
        if self.target == Some(request) {
            return None;
        }
        let previous = self.target;
        let initial_solid = previous.is_none() && self.ticket == 0 && request.dark.is_none();
        self.target = Some(request);
        if initial_solid {
            return None;
        }
        // A live clipped overlay keeps its transparent paint across a pure
        // geometry change: the previous clip stays visible until the next
        // commit replaces it, so a Dock resize or picker never flashes the
        // opaque fallback. The new ticket still retires the old receipt.
        let keep_live = self.live
            && self.layer.is_some()
            && request.dark.is_some()
            && geometry_only(previous, request);
        if !keep_live {
            self.live = false;
        }
        self.pending = false;
        self.ticket = self.ticket.wrapping_add(1);
        Some(self.ticket)
    }

    fn present(&mut self, ticket: u64, now: Request, start: bool, role: &str) -> bool {
        if self.ticket != ticket || self.target != Some(now) {
            if self.ticket == ticket {
                // Keep the retired request as the previous one so the next
                // begin still sees a geometry-only change and may hold its
                // clip instead of dropping to the opaque cover.
                self.pending = false;
                return true;
            }
            return false;
        }
        if start { self.shadow.take(); }
        if now.dark.is_none() || now.layout == Layout::Waiting {
            self.pending = false;
            // A transient settle keeps the installed clip; only giving up the
            // material drops it (and a native frame effect with it).
            if now.dark.is_none() {
                self.live = false;
                if self.layer.take().is_none() && now.hwnd != 0 && now.layout == Layout::NativeFrame {
                    // Clearing a prior framed Settings request is harmless on the
                    // normal Settings HWND. Overlays never extend the DWM frame.
                    set_desktop_acrylic(now.hwnd, None);
                }
            }
            return true;
        }
        let Layout::Overlay(geometry) = now.layout else {
            self.live = now.apply(role);
            return true;
        };

        if start {
            if let Some(reason) = super::bar::native::acrylic_refusal(now.hwnd) {
                self.layer.take();
                self.live = false;
                self.target = None;
                crate::logging::info(&format!("[gpui] {role}: Acrylic unavailable: {reason}"));
                return true;
            }
            let place = (|| -> windows::core::Result<()> {
                if self.layer.as_ref().is_none_or(|layer| layer.raw != now.hwnd) {
                    self.layer = Some(layer::Layer::new(now.hwnd)?);
                }
                self.layer.as_mut().unwrap().place(geometry)
            })();
            if let Err(e) = place {
                self.layer.take();
                self.live = false;
                self.target = None;
                crate::logging::warn(&format!("[gpui] {role}: Acrylic geometry {geometry:?} rejected: {e}"));
                return true;
            }
        }
        let Some(layer) = self.layer.as_mut() else { return false };
        match layer.ready() {
            Ok(true) => {
                self.pending = false;
                self.live = true;
                self.shadow = shadow::Shadow::new(now.hwnd, geometry);
                crate::logging::info(&format!("[gpui] {role}: clipped compositor Acrylic committed {geometry:?}"));
            }
            Ok(false) => self.pending = true,
            Err(e) => {
                self.pending = false;
                self.layer.take();
                self.live = false;
                self.target = None;
                crate::logging::warn(&format!("[gpui] {role}: Acrylic effect/commit not available: {e}"));
            }
        }
        true
    }

    #[cfg(test)]
    pub(super) fn finish(
        &mut self,
        ticket: u64,
        current: Request,
        apply: impl FnOnce(Request) -> bool,
    ) -> bool {
        if self.ticket != ticket {
            return false;
        }
        if self.target != Some(current) {
            // Selection or owner changed between draw and callback. Replan.
            self.target = None;
            return true;
        }
        self.live = apply(current) && current.dark.is_some();
        true
    }
}

#[cfg(test)]
mod gpui_desktop_surface_tests {
    use super::*;
    use PanelBackground::{Acrylic, Black, Glass, White};
    use ThemeMode::{Dark, Light};

    #[test]
    fn same_palette_preview_revert_and_reopen_require_current_window_proof() {
        let off = Request::new(Some(1), Black, Dark);
        let on = Request::new(Some(1), Acrylic, Dark);
        let mut s = Surface::open(off, |_| panic!("solid startup cannot touch DWM"));
        assert_eq!(off, Request::new(Some(1), White, Light));
        assert_eq!(off, Request::new(Some(1), Glass, Dark));
        let first = s.begin(on).unwrap();
        let revert = s.begin(off).unwrap();
        let last = s.begin(on).unwrap();
        assert!(!s.finish(first, on, |_| panic!("stale A-B-A callback")));
        assert!(!s.finish(revert, on, |_| panic!("obsolete revert")));
        assert!(!s.live());
        assert!(s.finish(last, on, |_| true));
        assert!(s.live());
        assert!(s.begin(on).is_none());
        let clear = s.begin(off).unwrap();
        assert!(!s.live());
        assert!(s.finish(clear, off, |r| { assert_eq!(r.dark, None); false }));
        assert!(!s.live());
        let new_owner = Request::new(Some(2), Acrylic, Dark);
        let reopened = Surface::open(new_owner, |_| false);
        assert!(!reopened.live());
    }

    #[test]
    fn compact_to_expanded_cannot_reuse_a_material_receipt() {
        let full = |w, h, dpi| Layout::sheets(w, h, dpi, Sheet { x: 0, y: 0, w, h, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded }, None);
        let compact = Request { layout: full(760, 60, 96), ..Request::new(Some(5), Acrylic, Light) };
        let big = Request { layout: full(760, 417, 96), ..compact };
        let scaled = Request { layout: full(1_140, 90, 144), ..compact };
        let mut state = Surface::default();
        let first = state.begin(compact).unwrap();
        let next = state.begin(big).unwrap();
        assert!(!state.finish(first, big, |_| panic!("stale compact")));
        assert!(state.finish(next, big, |_| true));
        assert!(state.live());
        let third = state.begin(scaled).unwrap();
        assert!(!state.live());
        assert!(state.finish(third, scaled, |_| true));
        assert!(state.live());
        let fourth = state.begin(compact).unwrap();
        assert!(!state.live());
        assert!(state.finish(fourth, compact, |_| true));
    }

    #[test]
    fn geometry_only_keeps_the_clip_for_a_resize_but_not_another_window_or_policy() {
        let full = |w, h, dpi| Layout::sheets(w, h, dpi, Sheet { x: 0, y: 0, w, h, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded }, None);
        let strip = Request { layout: full(209, 56, 96), ..Request::new(Some(7), Acrylic, Dark) };
        let wider = Request { layout: full(255, 56, 96), ..strip };
        let waiting = Request { layout: Layout::Waiting, ..strip };
        assert!(geometry_only(Some(strip), wider));
        assert!(geometry_only(Some(strip), waiting));
        assert!(!geometry_only(Some(strip), Request { hwnd: 8, ..strip }));
        assert!(!geometry_only(Some(strip), Request { policy: 3, ..strip }));
        assert!(!geometry_only(Some(strip), Request { dark: Some(false), ..strip }));
        assert!(!geometry_only(Some(strip), Request { dark: None, ..strip }));
        assert!(!geometry_only(None, wider));
        assert!(!geometry_only(Some(strip), strip));
    }

    #[test]
    fn picker_has_exactly_two_non_overlapping_material_clips() {
        let strip = Sheet { x: 60, y: 128, w: 200, h: 56, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
        let picker = Sheet { x: 0, y: 0, w: 320, h: 120, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
        let Layout::Overlay(g) = Layout::sheets(320, 184, 96, strip, Some(picker)) else {
            panic!("valid Dock layout")
        };
        assert_eq!(g.sheets().count(), 2);
        assert_eq!(strip.y - picker.h, 8);
        assert_eq!(Layout::sheets(320, 183, 96, strip, Some(picker)), Layout::Waiting);
        assert_eq!(Layout::sheets(320, 184, 96, strip, Some(Sheet { h: 129, ..picker })), Layout::Waiting);
    }

    #[test]
    fn independent_windows_and_same_theme_policy_refresh() {
        let launcher = Request::new(Some(41), Acrylic, Light);
        let dock = Request::new(Some(42), Acrylic, Light);
        let mut first = Surface::open(launcher, |_| true);
        let mut second = Surface::open(dock, |_| false);
        assert!(first.live());
        assert!(!second.live());
        let changed = Request { policy: 1, ..launcher };
        let ticket = first.begin(changed).unwrap();
        assert!(!first.live());
        assert!(first.finish(ticket, changed, |_| false));
        assert!(!first.live());
        assert!(first.begin(changed).is_none());
        let enabled = Request { policy: 2, ..dock };
        let retry = second.begin(enabled).unwrap();
        assert!(second.finish(retry, enabled, |_| true));
        assert!(second.live());
        assert!(!first.live());
    }

    #[test]
    fn policy_or_hwnd_changes_cannot_reuse_an_old_confirmation() {
        let on = Request::new(Some(1), Acrylic, Light);
        let mut s = Surface::open(on, |_| true);
        assert!(s.live());
        s.invalidate();
        assert!(!s.live());
        let denied = s.begin(on).unwrap();
        s.finish(denied, on, |_| false);
        assert!(!s.live());
        assert!(s.begin(on).is_none(), "failure must not spin on every draw");
        s.invalidate();
        let recovery = s.begin(on).unwrap();
        let other = Request::new(Some(2), Acrylic, Light);
        assert!(s.finish(recovery, other, |_| panic!("wrong window")));
        assert!(!s.live());
        let next = s.begin(other).unwrap();
        s.finish(next, other, |_| true);
        assert!(s.live());
        assert!(s.begin(Request::new(Some(2), Acrylic, Dark)).is_some());
        assert!(!s.live());
        assert!(!Request::new(None, Acrylic, Dark).apply("test"));
    }
}
