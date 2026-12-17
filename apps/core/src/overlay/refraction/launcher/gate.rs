//! A distinct ticket for every placement, even if the next one has the
//! same geometry. Cancel is terminal and beats a concurrent stale present.
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

use super::glass_ps::InkTone;

const PENDING: u8 = 0;
const LIVE_WHITE: u8 = InkTone::White as u8;
const LIVE_BLACK: u8 = InkTone::Black as u8;
const RETIRED: u8 = 3;
const FAILED: u8 = 4;

#[derive(Clone)]
pub(super) struct Ticket {
    after_qpc: i64,
    state: Arc<AtomicU8>,
}

impl Ticket {
    pub(super) fn new(after_qpc: i64) -> Self {
        Self {
            after_qpc,
            state: Arc::new(AtomicU8::new(PENDING)),
        }
    }

    pub(super) fn ink(&self) -> Option<InkTone> {
        match self.state.load(Ordering::Acquire) {
            LIVE_WHITE => Some(InkTone::White),
            LIVE_BLACK => Some(InkTone::Black),
            _ => None,
        }
    }

    pub(super) fn live(&self) -> bool { self.ink().is_some() }

    pub(super) fn current(&self) -> bool {
        matches!(self.state.load(Ordering::Acquire), PENDING | LIVE_WHITE | LIVE_BLACK)
    }

    pub(super) fn accepts(&self, stamp: i64) -> bool {
        stamp > self.after_qpc && self.current()
    }

    pub(super) fn acknowledge(&self, ink: InkTone) -> bool {
        self.state
            .compare_exchange(PENDING, ink as u8, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn failed(&self) -> bool {
        self.state.load(Ordering::Acquire) == FAILED
    }

    pub(super) fn fail(&self) {
        // An error from an old, canceled WGC session cannot poison a newer
        // placement: stopping a show or changing its geometry is terminal.
        let _ = self.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
            matches!(state, PENDING | LIVE_WHITE | LIVE_BLACK).then_some(FAILED)
        });
    }

    pub(super) fn retire(&self) {
        self.state.store(RETIRED, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_old_frame_or_late_completion_can_reopen_a_retired_placement() {
        let first = Ticket::new(201);
        let pending = first.clone();
        assert!(!pending.accepts(200));
        assert!(!pending.accepts(201));
        assert!(!first.live());
        assert!(pending.accepts(202));
        first.retire(); // hide or re-layout while the GPU was busy
        let reopened = Ticket::new(203);
        assert!(!pending.acknowledge(InkTone::Black));
        assert!(!pending.accepts(204));
        assert!(!reopened.live());
        assert!(!reopened.accepts(202));
        assert!(reopened.accepts(205));
        assert!(reopened.acknowledge(InkTone::Black));
        assert!(reopened.live());
        assert_eq!(reopened.ink(), Some(InkTone::Black));
        assert!(!reopened.acknowledge(InkTone::White));
        assert_eq!(reopened.ink(), Some(InkTone::Black));
        reopened.retire(); // failed or closed source after a successful frame
        assert!(!reopened.live());
        assert!(!reopened.acknowledge(InkTone::Black));
    }

    #[test]
    fn failure_only_belongs_to_the_current_optical_placement() {
        let old = Ticket::new(201);
        let fresh = Ticket::new(203);
        old.retire();
        old.fail();
        assert!(!old.failed());
        assert!(fresh.acknowledge(InkTone::Black));
        fresh.fail();
        assert!(fresh.failed());
        assert!(!fresh.live());
        assert!(!fresh.accepts(205));
        assert!(!fresh.acknowledge(InkTone::Black));
        assert!(Ticket::new(206).accepts(207));
    }
}
