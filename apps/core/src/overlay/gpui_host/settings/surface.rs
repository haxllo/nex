//! One backdrop per Settings window. Never accept another window's DWM result.
//! Draft changes preview here, without writing configuration or changing the
//! launcher. Revert goes through the same opaque-first path as a new selection.
use crate::config::PanelBackground;
use crate::overlay::{bar::native::set_desktop_acrylic, gpui_theme::ThemeMode};
use std::sync::OnceLock;

type Signal = (async_channel::Sender<()>, async_channel::Receiver<()>);
static POLICY: OnceLock<Signal> = OnceLock::new();

pub(in crate::overlay) fn invalidate_material() {
    if let Some((tx, _)) = POLICY.get() {
        let _ = tx.try_send(());
    }
}

// There is at most one editor. The callback on the host thread only coalesces
// broadcasts; the editor re-reads current policy, never a queued old value.
pub(super) fn changes() -> async_channel::Receiver<()> {
    POLICY.get_or_init(|| async_channel::bounded(1)).1.clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    hwnd: isize,
    // None = solid. Glass is a different renderer, not an alias for Acrylic.
    dark: Option<bool>,
}

impl Request {
    pub(super) fn new(hwnd: Option<isize>, panel: PanelBackground, mode: ThemeMode) -> Self {
        Self {
            hwnd: hwnd.unwrap_or_default(),
            dark: (panel == PanelBackground::Acrylic).then_some(mode == ThemeMode::Dark),
        }
    }

    pub(super) fn apply(self) -> bool {
        let live = self.hwnd != 0 && set_desktop_acrylic(self.hwnd, self.dark);
        if self.dark.is_some() {
            if live {
                crate::logging::info("[gpui] Settings: DWM Desktop Acrylic accepted");
            } else {
                crate::logging::info("[gpui] Settings: Acrylic unavailable; using solid surface");
            }
        }
        live
    }
}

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
        self.target = Some(request);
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
mod gpui_settings_surface_tests {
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
        assert!(!Request::new(None, Acrylic, Dark).apply());
    }
}
