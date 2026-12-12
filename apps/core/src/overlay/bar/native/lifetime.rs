//! Transaction for the native-only AppBar. Preparing a window does not
//! reserve the desktop. A changed shell band requires a *new* paint receipt.
use std::time::{Duration, Instant};

pub(super) const HEARTBEAT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub(super) enum Frame {
    Waiting,
    Painted,
    Live,
    Moved,
}
#[derive(Default, Debug, PartialEq, Eq, Copy, Clone)]
pub(super) enum Phase {
    #[default]
    Disabled,
    Fullscreen,
    Preparing,
    Visible,
    Backoff,
}

pub(super) trait Desktop {
    // A live receipt includes current ownership, placement and UI heartbeat.
    fn advance(&mut self) -> Result<Frame, &'static str>;
    fn fullscreen(&self) -> bool;
    /// False if the Shell put us somewhere other than the painted band.
    fn reserve(&mut self) -> Result<bool, &'static str>;
    fn reveal(&mut self) -> Result<(), &'static str>;
    fn publish(&self);
    /// Invalidate input, visibility and the shell lease. Only retain the
    /// unregistered HWND when we need its corrected coordinates.
    fn release(&mut self, keep_geometry: bool);
}

#[derive(Default)]
pub(super) struct Lifetime {
    pub phase: Phase,
    retry: Option<Instant>,
    failures: usize,
    corrections: usize,
    waiting_since: Option<Instant>,
}

impl Lifetime {
    pub(super) fn tick(
        &mut self,
        desktop: &mut impl Desktop,
        now: Instant,
        enabled: bool,
    ) -> Result<Phase, &'static str> {
        if !enabled || desktop.fullscreen() {
            return Ok(self.park(desktop, enabled));
        }
        if self.retry.is_some_and(|at| now < at) {
            return Ok(Phase::Backoff);
        }
        self.retry = None;
        let result = self.try_show(desktop, now);
        match result {
            Ok(phase) => {
                self.phase = phase;
                Ok(phase)
            }
            Err(reason) => {
                // A lost bridge, rejected edge, failed menu or hung renderer
                // must not leave a clickable strip or a blank reservation.
                desktop.release(false);
                let delays = [1, 3, 10, 30];
                let delay = delays[self.failures.min(delays.len() - 1)];
                self.failures = self.failures.saturating_add(1);
                self.retry = Some(now + Duration::from_secs(delay));
                self.phase = Phase::Backoff;
                self.corrections = 0;
                self.waiting_since = None;
                Err(reason)
            }
        }
    }
    fn park(&mut self, desktop: &mut impl Desktop, enabled: bool) -> Phase {
        let phase = if enabled {
            Phase::Fullscreen
        } else {
            Phase::Disabled
        };
        // Fullscreen can reclaim the display during the exact same tick
        // in which we resumed. Phase alone cannot tell us we own nothing.
        desktop.release(false);
        *self = Self {
            phase,
            ..Self::default()
        };
        phase
    }
    fn reprepare(&mut self, desktop: &mut impl Desktop) -> Result<Phase, &'static str> {
        if self.corrections >= 2 {
            return Err("shell band did not settle");
        }
        self.corrections += 1;
        desktop.release(true);
        Ok(Phase::Preparing)
    }
    fn try_show(
        &mut self,
        desktop: &mut impl Desktop,
        now: Instant,
    ) -> Result<Phase, &'static str> {
        match desktop.advance()? {
            Frame::Waiting | Frame::Painted if self.phase == Phase::Visible => {
                return Err("lost presented frame");
            }
            Frame::Waiting => {
                let since = self.waiting_since.get_or_insert(now);
                if now.saturating_duration_since(*since) >= Duration::from_secs(12) {
                    return Err("native startup deadline expired");
                }
                return Ok(Phase::Preparing);
            }
            Frame::Moved => return self.reprepare(desktop),
            Frame::Painted => {
                if desktop.fullscreen() {
                    return Ok(self.park(desktop, true));
                }
                if !desktop.reserve()? {
                    return self.reprepare(desktop);
                }
                if desktop.fullscreen() {
                    return Ok(self.park(desktop, true));
                }
                desktop.reveal()?;
            }
            Frame::Live if self.phase != Phase::Visible => return Err("unverified live frame"),
            Frame::Live => {}
        }
        desktop.publish();
        self.waiting_since = None;
        self.corrections = 0;
        self.failures = 0;
        Ok(Phase::Visible)
    }
}

#[cfg(test)]
mod gpui_page_free_owner_tests {
    use super::*;
    use std::cell::Cell;

    struct Fake {
        frame: Result<Frame, &'static str>,
        granted: Result<bool, &'static str>,
        reveal_ok: bool,
        fullscreen: bool,
        fullscreen_at_commit: bool,
        reserved: bool,
        visible: bool,
        advertised: Cell<bool>,
        registrations: u32,
        polls: u32,
        corrections: u32,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                frame: Ok(Frame::Waiting),
                granted: Ok(true),
                reveal_ok: true,
                fullscreen: false,
                fullscreen_at_commit: false,
                reserved: false,
                visible: false,
                advertised: Cell::new(false),
                registrations: 0,
                polls: 0,
                corrections: 0,
            }
        }
    }
    impl Fake {
        fn assert_released(&self) {
            assert!(!self.reserved && !self.visible && !self.advertised.get());
        }
    }
    impl Desktop for Fake {
        fn advance(&mut self) -> Result<Frame, &'static str> {
            self.polls += 1;
            self.frame
        }
        fn fullscreen(&self) -> bool {
            self.fullscreen
        }
        fn reserve(&mut self) -> Result<bool, &'static str> {
            assert!(!self.reserved && !self.advertised.get());
            assert_eq!(self.frame, Ok(Frame::Painted));
            self.registrations += 1;
            self.reserved = true;
            self.fullscreen |= self.fullscreen_at_commit;
            self.granted
        }
        fn reveal(&mut self) -> Result<(), &'static str> {
            assert!(!self.fullscreen && self.reserved && !self.advertised.get());
            if !self.reveal_ok {
                return Err("DWM refused reveal");
            }
            self.visible = true;
            self.frame = Ok(Frame::Live);
            Ok(())
        }
        fn publish(&self) {
            assert!(self.visible && self.reserved && !self.fullscreen);
            self.advertised.set(true);
        }
        fn release(&mut self, keep: bool) {
            self.reserved = false;
            self.visible = false;
            self.advertised.set(false);
            self.corrections += u32::from(keep);
            self.frame = Ok(Frame::Waiting);
        }
    }

    #[test]
    fn paint_then_edge_then_reveal_and_exactly_one_registration() {
        let mut state = Lifetime::default();
        let mut host = Fake::default();
        let now = Instant::now();
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Preparing));
        host.assert_released();
        assert_eq!(host.registrations, 0);
        host.frame = Ok(Frame::Painted);
        for _ in 0..25 {
            assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Visible));
            assert!(host.advertised.get());
        }
        assert_eq!(host.registrations, 1);
        assert_eq!(state.tick(&mut host, now, false), Ok(Phase::Disabled));
        host.assert_released();
    }

    #[test]
    fn a_changed_shell_proposal_or_reflow_cannot_reuse_an_old_frame() {
        let mut state = Lifetime::default();
        let now = Instant::now();
        let mut host = Fake {
            frame: Ok(Frame::Painted),
            granted: Ok(false),
            ..Fake::default()
        };
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Preparing));
        host.assert_released();
        assert_eq!(host.corrections, 1);
        host.granted = Ok(true);
        state.tick(&mut host, now, true).unwrap();
        assert_eq!(host.registrations, 1);
        host.frame = Ok(Frame::Painted);
        state.tick(&mut host, now, true).unwrap();
        assert!(host.advertised.get());
        host.frame = Ok(Frame::Moved);
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Preparing));
        host.assert_released();
        assert_eq!(host.corrections, 2);
    }

    #[test]
    fn fullscreen_is_a_normal_release_and_immediate_fresh_resume_even_during_reserve() {
        let mut state = Lifetime::default();
        let now = Instant::now();
        let mut host = Fake {
            frame: Ok(Frame::Painted),
            ..Fake::default()
        };
        state.tick(&mut host, now, true).unwrap();
        host.fullscreen = true;
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Fullscreen));
        host.assert_released();
        host.fullscreen = false;
        host.frame = Ok(Frame::Painted);
        host.fullscreen_at_commit = true;
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Fullscreen));
        host.assert_released();
        host.fullscreen = false;
        host.fullscreen_at_commit = false;
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Preparing));
        host.frame = Ok(Frame::Painted);
        assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Visible));
    }

    #[test]
    fn rejected_reservation_or_failed_reveal_releases_before_throttled_retry() {
        for (granted, reveal_ok) in [(Err("shell refused"), true), (Ok(true), false)] {
            let mut state = Lifetime::default();
            let now = Instant::now();
            let mut host = Fake {
                frame: Ok(Frame::Painted),
                granted,
                reveal_ok,
                ..Fake::default()
            };
            assert!(state.tick(&mut host, now, true).is_err());
            host.assert_released();
            assert_eq!(state.tick(&mut host, now, true), Ok(Phase::Backoff));
            assert_eq!(host.polls, 1);
            host.frame = Ok(Frame::Painted);
            host.granted = Ok(true);
            host.reveal_ok = true;
            assert_eq!(
                state.tick(&mut host, now + Duration::from_secs(1), true),
                Ok(Phase::Visible)
            );
        }
    }

    #[test]
    fn dead_renderer_stale_heartbeat_or_missing_live_receipt_cannot_keep_a_lease() {
        for failure in [
            Err("lost bridge"),
            Err("expired heartbeat"),
            Err("lost popup"),
            Ok(Frame::Waiting),
            Ok(Frame::Painted),
        ] {
            let mut state = Lifetime::default();
            let now = Instant::now();
            let mut host = Fake {
                frame: Ok(Frame::Painted),
                ..Fake::default()
            };
            state.tick(&mut host, now, true).unwrap();
            host.frame = failure;
            assert!(state.tick(&mut host, now + HEARTBEAT, true).is_err());
            host.assert_released();
            assert_eq!(host.registrations, 1);
        }
    }

    #[test]
    fn missing_bridge_invalid_paint_and_unsettled_shell_are_bounded() {
        let mut state = Lifetime::default();
        let now = Instant::now();
        let mut host = Fake::default();
        state.tick(&mut host, now, true).unwrap();
        assert!(
            state
                .tick(&mut host, now + Duration::from_secs(12), true)
                .is_err()
        );
        assert_eq!(host.registrations, 0);
        host.assert_released();
        state.tick(&mut host, now, false).unwrap();
        host.frame = Ok(Frame::Live);
        assert!(state.tick(&mut host, now, true).is_err());
        host.assert_released();
        state.tick(&mut host, now, false).unwrap();
        host.granted = Ok(false);
        for i in 0..3 {
            host.frame = Ok(Frame::Painted);
            assert_eq!(state.tick(&mut host, now, true).is_err(), i == 2);
            host.assert_released();
        }
        assert_eq!(state.phase, Phase::Backoff);
    }
}
