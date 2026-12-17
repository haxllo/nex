//! Per-view Windows Acrylic. The material choice is shared, never the HWND,
//! receipt, palette or lifetime. A failed request paints the normal solid face.
use crate::config::PanelBackground;
use crate::overlay::{bar::native::set_desktop_acrylic, gpui_theme::ThemeMode};
use gpui::{Context, Window, prelude::*};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicUsize, Ordering};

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

    fn request(&self, window: &Window) -> Request {
        let (panel, mode) = self.style();
        let hwnd = match HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) {
            Some(RawWindowHandle::Win32(win)) => Some(win.hwnd.get()),
            _ => None,
        };
        let mut request = Request::new(hwnd, panel, mode);
        if request.dark.is_some() {
            request.policy = revision();
        }
        request
    }

    /// Paint the cover first. A quick A → B → A cannot let the old callback
    /// open a hole in a new scene, and a destroyed view cannot apply DWM.
    fn draw_acrylic(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let request = self.request(window);
        if let Some(ticket) = self.surface().begin(request) {
            let weak = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let current = view.request(window);
                    if view.surface().finish(ticket, current, |r| r.apply(Self::ROLE)) {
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
pub(super) struct Request {
    hwnd: isize,
    policy: usize,
    // None = solid. Glass is a different renderer, not an alias for Acrylic.
    dark: Option<bool>,
}

impl Request {
    pub(super) fn new(hwnd: Option<isize>, panel: PanelBackground, mode: ThemeMode) -> Self {
        Self {
            hwnd: hwnd.unwrap_or_default(),
            policy: 0,
            dark: (panel == PanelBackground::Acrylic).then_some(mode == ThemeMode::Dark),
        }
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
}

impl Surface {
    /// This HWND is still hidden and has no previous transparent content.
    pub(super) fn open(request: Request, apply: impl FnOnce(Request) -> bool) -> Self {
        Self {
            target: Some(request),
            ticket: 0,
            live: request.dark.is_some() && apply(request),
        }
    }

    pub(super) fn invalidate(&mut self) {
        if self.target.is_some_and(|r| r.dark.is_some()) {
            self.target = None;
            self.live = false;
            self.ticket = self.ticket.wrapping_add(1);
        }
    }

    pub(super) fn live(&self) -> bool {
        self.live
    }

    /// Render solid pixels now. Changing DWM before this draw has presented
    /// could reveal the desktop through the previous swap-chain frame.
    pub(super) fn begin(&mut self, request: Request) -> Option<u64> {
        if self.target == Some(request) {
            return None;
        }
        let initial_solid = self.target.is_none() && self.ticket == 0 && request.dark.is_none();
        self.target = Some(request);
        if initial_solid {
            return None;
        }
        self.live = false;
        self.ticket = self.ticket.wrapping_add(1);
        Some(self.ticket)
    }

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
