//! Each crop and each polarity handoff owns an exact receipt. No cover from
//! an older placement or earlier A→B→A can open the current optical sheet.
use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
use super::glass_ps::InkTone;

const MASK: u64 = 0xff;
const PENDING: u64 = 0;
const LIVE_WHITE: u64 = InkTone::White as u64;
const LIVE_BLACK: u64 = InkTone::Black as u64;
const RETIRED: u64 = 3;
const FAILED: u64 = 4;
const WAIT_WHITE: u64 = 5;
const WAIT_BLACK: u64 = 6;
const COVERED_WHITE: u64 = 7;
const COVERED_BLACK: u64 = 8;
const SERIAL: u64 = MASK + 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::overlay::refraction) struct CoverToken(u64);

impl CoverToken {
    pub(in crate::overlay::refraction) fn tone(self) -> InkTone {
        if self.0 & MASK == WAIT_WHITE { InkTone::White } else { InkTone::Black }
    }
    fn covered(self) -> u64 { self.0 + 2 }
}

pub(in crate::overlay::refraction) enum InkFrame {
    Solid,
    Live(InkTone),
    Cover(InkTone, Option<CoverToken>),
}

#[derive(Clone)]
pub(in crate::overlay::refraction) struct Ticket {
    after_qpc: i64,
    state: Arc<AtomicU64>,
}

impl Ticket {
    pub(in crate::overlay::refraction) fn new(after_qpc: i64) -> Self {
        Self { after_qpc, state: Arc::new(AtomicU64::new(PENDING)) }
    }

    pub(in crate::overlay::refraction) fn frame(&self) -> InkFrame {
        let state = self.state.load(Ordering::Acquire);
        match state & MASK {
            LIVE_WHITE => InkFrame::Live(InkTone::White),
            LIVE_BLACK => InkFrame::Live(InkTone::Black),
            WAIT_WHITE => InkFrame::Cover(InkTone::White, Some(CoverToken(state))),
            WAIT_BLACK => InkFrame::Cover(InkTone::Black, Some(CoverToken(state))),
            COVERED_WHITE => InkFrame::Cover(InkTone::White, None),
            COVERED_BLACK => InkFrame::Cover(InkTone::Black, None),
            _ => InkFrame::Solid,
        }
    }

    pub(in crate::overlay::refraction) fn ink(&self) -> Option<InkTone> {
        if let InkFrame::Live(ink) = self.frame() { Some(ink) } else { None }
    }

    #[cfg(test)]
    pub(in crate::overlay::refraction) fn live(&self) -> bool { self.ink().is_some() }

    pub(in crate::overlay::refraction) fn pending(&self) -> bool { self.state.load(Ordering::Acquire) == PENDING }

    pub(in crate::overlay::refraction) fn current(&self) -> bool {
        !matches!(self.state.load(Ordering::Acquire) & MASK, RETIRED | FAILED)
    }

    pub(in crate::overlay::refraction) fn accepts(&self, stamp: i64) -> bool { stamp > self.after_qpc && self.current() }

    pub(in crate::overlay::refraction) fn acknowledge(&self, ink: InkTone) -> bool {
        self.change(PENDING, ink as u64)
    }

    // Liquid transmission is independent of the foreground. Publish only
    // the ink change, preserving the placement and retirement barrier.
    pub(in crate::overlay::refraction) fn switch_ink(&self, held: InkTone, next: InkTone) -> bool {
        let state = self.state.load(Ordering::Acquire);
        state & MASK == held as u64 && held != next
            && self.change(state, (state & !MASK) | next as u64)
    }

    pub(in crate::overlay::refraction) fn arm_cover(&self, next: InkTone) -> Option<CoverToken> {
        let state = self.state.load(Ordering::Acquire);
        let (current, next_state) = match next {
            InkTone::White => (LIVE_BLACK, WAIT_WHITE),
            InkTone::Black => (LIVE_WHITE, WAIT_BLACK),
        };
        if state & MASK != current { return None; }
        let next = (state & !MASK).checked_add(SERIAL)? | next_state;
        self.change(state, next).then_some(CoverToken(next))
    }

    pub(in crate::overlay::refraction) fn cover_painted(&self, token: CoverToken) -> bool {
        self.change(token.0, token.covered())
    }

    pub(in crate::overlay::refraction) fn protected_by(&self, token: CoverToken) -> bool {
        self.state.load(Ordering::Acquire) == token.covered()
    }

    pub(in crate::overlay::refraction) fn reveal_covered(&self, token: CoverToken) -> bool {
        self.change(token.covered(), (token.0 & !MASK) | token.tone() as u64)
    }

    // The worker has not touched the lower frame if the cover was never
    // acknowledged. On that timeout, return to the known old ink rather
    // than leave a permanent covering panel after a suspended frame clock.
    pub(in crate::overlay::refraction) fn cancel_unpainted(&self, token: CoverToken, previous: InkTone) -> bool {
        self.change(token.0, (token.0 & !MASK) | previous as u64)
    }

    pub(in crate::overlay::refraction) fn failed(&self) -> bool { self.state.load(Ordering::Acquire) == FAILED }

    pub(in crate::overlay::refraction) fn fail(&self) {
        let _ = self.state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
            (!matches!(state & MASK, RETIRED | FAILED)).then_some(FAILED)
        });
    }

    pub(in crate::overlay::refraction) fn retire(&self) { self.state.store(RETIRED, Ordering::Release); }

    fn change(&self, from: u64, to: u64) -> bool {
        self.state.compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use InkTone::{Black, White};

    #[test]
    fn gpui_glass_placement_denies_stale_frames_and_late_receipts() {
        let a = Ticket::new(201);
        assert!(!a.accepts(201));
        assert!(a.accepts(202));
        assert!(a.acknowledge(Black));
        let cover = a.arm_cover(White).unwrap();
        assert!(!a.live());
        a.retire();
        assert!(!a.cover_painted(cover));
        assert!(!a.reveal_covered(cover));
        a.fail();
        assert!(!a.failed());
        let b = Ticket::new(203);
        assert!(!b.accepts(203));
        assert!(b.accepts(204));
        assert!(!b.cover_painted(cover));
    }

    #[test]
    fn liquid_switch_never_opens_a_pending_or_retired_sheet() {
        let ticket = Ticket::new(0);
        assert!(!ticket.switch_ink(Black, White));
        assert!(ticket.acknowledge(Black));
        assert!(ticket.switch_ink(Black, White));
        assert_eq!(ticket.ink(), Some(White));
        assert!(!ticket.switch_ink(Black, White));
        ticket.retire();
        assert!(!ticket.switch_ink(White, Black));
    }

    #[test]
    fn gpui_glass_requires_cover_and_matching_generation_before_new_ink() {
        let ticket = Ticket::new(0);
        assert!(ticket.acknowledge(Black));
        let a = ticket.arm_cover(White).unwrap();
        assert!(matches!(ticket.frame(), InkFrame::Cover(White, Some(_))));
        assert!(!ticket.reveal_covered(a));
        assert!(ticket.cover_painted(a));
        assert!(matches!(ticket.frame(), InkFrame::Cover(White, None)));
        assert!(!ticket.cancel_unpainted(a, Black));
        assert!(ticket.reveal_covered(a));
        assert_eq!(ticket.ink(), Some(White));

        let b = ticket.arm_cover(Black).unwrap();
        assert!(ticket.cover_painted(b) && ticket.reveal_covered(b));
        let c = ticket.arm_cover(White).unwrap();
        assert_ne!(a, c);
        assert!(!ticket.cover_painted(a));
        assert!(!ticket.reveal_covered(c));
        assert!(ticket.cancel_unpainted(c, Black));
        assert_eq!(ticket.ink(), Some(Black));
        assert!(!ticket.cover_painted(c));
        ticket.fail();
        assert!(ticket.failed() && !ticket.current());
    }
}
