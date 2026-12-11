//! A single decision per owner pass for both presenters. Display-only changes
//! publish the last machine sample without polling Windows or delaying the next sample.
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Update {
    None,
    Present,
    SampleAndPresent,
}

#[derive(Default)]
pub(super) struct Refresh {
    last_sample: Option<Instant>,
}

impl Refresh {
    pub(super) fn seeded(now: Instant) -> Self {
        Self {
            last_sample: Some(now),
        }
    }

    pub(super) fn next(
        &mut self,
        now: Instant,
        shown: bool,
        display_dirty: bool,
        machine_dirty: bool,
        interval: Duration,
    ) -> Update {
        if !shown {
            self.last_sample = None;
            return Update::None;
        }
        if machine_dirty
            || self
                .last_sample
                .is_none_or(|last| now.saturating_duration_since(last) >= interval)
        {
            self.last_sample = Some(now);
            Update::SampleAndPresent
        } else if display_dirty {
            Update::Present
        } else {
            Update::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Update::*, *};
    const POLL: Duration = Duration::from_secs(10);

    #[test]
    fn setting_changes_reuse_the_seed_without_postponing_the_machine_poll() {
        let t = Instant::now();
        let mut r = Refresh::seeded(t);
        assert_eq!(r.next(t, true, true, false, POLL), Present);
        assert_eq!(r.next(t + POLL / 2, true, true, false, POLL), Present);
        assert_eq!(r.next(t + POLL, true, false, false, POLL), SampleAndPresent);
        assert_eq!(r.next(t + POLL, true, false, false, POLL), None);
    }

    #[test]
    fn simultaneous_display_machine_and_timeout_requests_collapse_to_one_sample() {
        let t = Instant::now();
        let mut r = Refresh::seeded(t);
        assert_eq!(r.next(t + POLL, true, true, true, POLL), SampleAndPresent);
        assert_eq!(r.next(t + POLL, true, false, false, POLL), None);
        assert_eq!(r.next(t + POLL, true, false, true, POLL), SampleAndPresent);
    }

    #[test]
    fn hidden_skips_even_if_dirty_and_reveal_is_immediate() {
        let t = Instant::now();
        let mut r = Refresh::seeded(t);
        assert_eq!(r.next(t, false, true, true, POLL), None);
        assert_eq!(r.next(t, true, false, false, POLL), SampleAndPresent);
    }
}
