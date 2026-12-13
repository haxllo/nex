//! An out-of-band recovery route. A tray icon by itself becomes unreachable
//! when Explorer is hidden. The tray thread must also own the restore shortcut,
//! keep its message window alive and answer fresh, current-session challenges.
use super::{RECOVERY_TTL, recent_recovery};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const SHORTCUT: &str = "Ctrl+Alt+Shift+F11";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Access {
    Waiting,
    Conflict,
    Lost,
    Ready,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Challenge {
    pub(crate) on: bool,
    generation: u64,
    sent: Instant,
}

#[derive(Default)]
struct State {
    generation: u64,
    on: bool,
    pending: Option<Instant>,
    receipt: Option<(Instant, Access)>,
    revoked: bool,
}

#[derive(Default, Clone)]
pub(crate) struct Guard(Arc<Mutex<State>>);

impl Guard {
    /// A missed response cannot accumulate unbounded work on the tray owner.
    /// Receipts use the *send* timestamp; draining an old queue proves nothing.
    pub(crate) fn challenge(&self, on: bool, now: Instant) -> Option<Challenge> {
        let mut state = self.0.lock().ok()?;
        if state.on != on {
            state.generation = state.generation.wrapping_add(1);
            state.receipt = None;
            state.revoked = false;
            state.on = on;
        } else if !on
            || state.revoked
            || state.pending.is_some()
            || state.receipt.is_some_and(|(sent, _)| {
                now.saturating_duration_since(sent) < Duration::from_secs(1)
            })
        {
            return None;
        }
        state.pending = Some(now);
        Some(Challenge {
            on,
            generation: state.generation,
            sent: now,
        })
    }

    pub(crate) fn answer(&self, challenge: Challenge, access: Access) {
        if let Ok(mut state) = self.0.lock()
            && state.generation == challenge.generation
            && !state.revoked
            && state.pending == Some(challenge.sent)
        {
            state.pending = None;
            state.receipt = Some((challenge.sent, access));
        }
    }

    /// Restore wins even against already queued enables. Only Off → On can
    /// authorise the next replacement after a user presses the escape chord.
    pub(crate) fn revoke(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.revoked = true;
            state.receipt = None;
        }
    }

    pub(crate) fn access(&self, now: Instant) -> Access {
        let Ok(state) = self.0.lock() else {
            return Access::Lost;
        };
        if !state.on || state.revoked {
            return Access::Lost;
        }
        match state.receipt {
            Some((sent, access)) if recent_recovery(Some(sent), now) => access,
            None if recent_recovery(state.pending, now) => Access::Waiting,
            _ => Access::Lost,
        }
    }
}

/// A hidden dock is intentional. On return from a hidden state, allow an
/// already healthy lease to survive the first paint but bound that grace.
/// A lost visible renderer cannot be made healthy by simply hiding it.
#[derive(Default)]
pub(super) struct PresentationHealth {
    returning: bool,
    awaiting: Option<Instant>,
    lost: bool,
}

impl PresentationHealth {
    pub(super) fn transition(&mut self) {
        self.returning = true;
        self.awaiting = None;
    }

    pub(super) fn allows(&mut self, now: Instant, hidden: bool, fresh: bool, held: bool) -> bool {
        if hidden {
            self.transition();
            return !self.lost;
        }
        if fresh {
            *self = Self::default();
            return true;
        }
        let since = *self.awaiting.get_or_insert(now);
        if now.saturating_duration_since(since) >= RECOVERY_TTL || (held && !self.returning) {
            self.lost = true;
        }
        held && self.returning && !self.lost
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_or_delayed_shortcut_proof_never_arms_a_new_session() {
        let guard = Guard::default();
        let t = Instant::now();
        let stale = guard.challenge(true, t).unwrap();
        assert_eq!(guard.access(t), Access::Waiting);
        assert!(guard.challenge(true, t + RECOVERY_TTL).is_none());
        guard.answer(stale, Access::Ready);
        assert_eq!(guard.access(t + RECOVERY_TTL), Access::Lost);
        let request = guard.challenge(true, t + RECOVERY_TTL).unwrap();
        guard.revoke();
        guard.answer(request, Access::Ready);
        assert_eq!(guard.access(t + RECOVERY_TTL), Access::Lost);
        guard.challenge(false, t).unwrap();
        let current = guard.challenge(true, t).unwrap();
        guard.answer(stale, Access::Ready);
        assert_eq!(guard.access(t), Access::Waiting);
        guard.answer(current, Access::Conflict);
        assert_eq!(guard.access(t), Access::Conflict);
    }

    #[test]
    fn intentional_hide_keeps_recovery_but_a_missing_new_frame_times_out() {
        let t = Instant::now();
        let mut p = PresentationHealth::default();
        assert!(p.allows(t, true, false, false));
        assert!(p.allows(t + RECOVERY_TTL, true, false, true));
        assert!(p.allows(t + RECOVERY_TTL, false, false, true));
        assert!(!p.allows(t + 2 * RECOVERY_TTL, false, false, true));
        assert!(!p.allows(t + 2 * RECOVERY_TTL, true, false, false));
        assert!(p.allows(t + 2 * RECOVERY_TTL, false, true, false));
        assert!(!p.allows(t + 2 * RECOVERY_TTL, false, false, true));
    }
}
