//! Bounded binary scene votes. No pixels, luminance, histograms or brightness
//! samples reach this state machine. A still backdrop can settle after one
//! accepted vote; while frames are changing require two consistent votes.
use std::time::{Duration, Instant};
use super::{glass_ps::{GlassPs, InkTone, SurfaceInk}, gate::{CoverToken, Ticket}};

pub(in crate::overlay::refraction) const PULSE: Duration = Duration::from_millis(40);
pub(in crate::overlay::refraction) const PROBE_TIMEOUT: Duration = Duration::from_millis(240);
pub(in crate::overlay::refraction) const COVER_TIMEOUT: Duration = Duration::from_millis(400);
const INTERVAL: Duration = Duration::from_millis(200);
const DWELL: Duration = Duration::from_millis(280);
const FRESH: Duration = Duration::from_millis(160);
const COOLDOWN: Duration = Duration::from_millis(900);

#[derive(Clone, Copy)]
pub(in crate::overlay::refraction) struct Probe {
    stamp: i64,
    captured: Instant,
    pub(in crate::overlay::refraction) queued: Instant,
}

struct Candidate {
    tone: InkTone,
    since: Instant,
    frame: Probe,
    count: u8,
}

#[derive(Default)]
pub(in crate::overlay::refraction) struct Watch {
    latest: Option<(i64, Instant)>,
    used: Option<i64>,
    last_probe: Option<Instant>,
    locked: Option<Instant>,
    candidate: Option<Candidate>,
    pub(in crate::overlay::refraction) pending: Option<Probe>,
    pub(in crate::overlay::refraction) handoff: Option<(CoverToken, Instant)>,
}

impl Watch {
    // All liquid sheets use the same vote timing. A palette change only
    // invalidates the GPUI foreground, even when the source goes still.
    pub(in crate::overlay::refraction) fn update_liquid(
        &mut self, shader: &GlassPs, ink: &SurfaceInk, ticket: &Ticket, now: Instant,
    ) -> Result<bool, String> {
        let Some(held) = ink.tone() else { return Ok(false) };
        if let Some(probe) = self.pending {
            if now.duration_since(probe.queued) >= PROBE_TIMEOUT {
                self.pending.take();
            } else if let Some(result) = shader.poll_ink_probe(ink)? {
                self.hint(result, held, now);
            }
        }
        if let Some(next) = self.ready(now) && ticket.switch_ink(held, next) {
            ink.set_tone(next);
            self.switched(now);
            return Ok(true);
        }
        if self.start_probe(now) { shader.queue_ink_probe(ink)?; }
        Ok(false)
    }

    pub(in crate::overlay::refraction) fn fresh_frame(&self, stamp: i64) -> bool {
        self.latest.is_none_or(|(seen, _)| stamp > seen)
    }

    pub(in crate::overlay::refraction) fn note_frame(&mut self, stamp: i64, now: Instant) {
        if self.fresh_frame(stamp) {
            self.latest = Some((stamp, now));
        }
    }

    pub(in crate::overlay::refraction) fn active(&self) -> bool {
        self.pending.is_some() || self.handoff.is_some() || self.candidate.is_some()
            || (self.latest.zip(self.used).is_some_and(|((stamp, _), used)| stamp > used)
                || (self.latest.is_some() && self.used.is_none()))
    }

    pub(in crate::overlay::refraction) fn start_probe(&mut self, now: Instant) -> bool {
        if self.pending.is_some() || self.handoff.is_some()
            || self.locked.is_some_and(|until| now < until)
            || self.last_probe.is_some_and(|last| now.duration_since(last) < INTERVAL)
        {
            return false;
        }
        let Some((stamp, captured)) = self.latest else { return false };
        if self.used.is_some_and(|used| stamp <= used) { return false; }
        self.used = Some(stamp);
        self.last_probe = Some(now);
        self.pending = Some(Probe { stamp, captured, queued: now });
        true
    }

    pub(in crate::overlay::refraction) fn hint(&mut self, result: InkTone, held: InkTone, now: Instant) {
        let Some(frame) = self.pending.take() else { return };
        if result == held {
            self.candidate = None;
            return;
        }
        let (since, count) = self.candidate.as_ref()
            .filter(|v| v.tone == result && frame.captured.duration_since(v.frame.captured) <= Duration::from_secs(1))
            .map_or((now, 1), |v| (v.since, v.count.saturating_add(1)));
        self.candidate = Some(Candidate { tone: result, since, frame, count });
    }

    pub(in crate::overlay::refraction) fn ready(&mut self, now: Instant) -> Option<InkTone> {
        if self.handoff.is_some() || self.pending.is_some() { return None; }
        let v = self.candidate.as_ref()?;
        let (latest, _) = self.latest?;
        let safe = latest == v.frame.stamp
            || v.count >= 2 && now.duration_since(v.frame.captured) <= FRESH;
        // If no further samples can corroborate a stale result, let the
        // worker go back to waiting on actual frames, not a forever timer.
        if latest == self.used.unwrap_or_default()
            && !safe && now.duration_since(v.frame.captured) > FRESH {
            self.candidate = None;
            return None;
        }
        (safe && now.duration_since(v.since) >= DWELL).then_some(v.tone)
    }

    pub(in crate::overlay::refraction) fn switched(&mut self, now: Instant) {
        self.handoff = None;
        self.pending = None;
        self.candidate = None;
        self.locked = Some(now + COOLDOWN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use InkTone::{Black, White};

    #[test]
    fn gpui_live_ink_settles_a_bright_to_dark_still_without_sampling_a_stale_crop_again() {
        let t = Instant::now();
        let mut w = Watch::default();
        w.note_frame(100, t);
        assert!(w.start_probe(t));
        w.hint(White, Black, t + PULSE);
        assert!(!w.start_probe(t + INTERVAL));
        assert_eq!(w.ready(t + INTERVAL), None);
        assert_eq!(w.ready(t + PULSE + DWELL), Some(White));
    }

    #[test]
    fn gpui_live_ink_ignores_transient_flashes_and_requires_two_votes_under_motion() {
        let t = Instant::now();
        let mut w = Watch::default();
        w.note_frame(100, t);
        assert!(w.start_probe(t));
        w.hint(White, Black, t + PULSE);
        w.note_frame(200, t + INTERVAL);
        assert!(w.start_probe(t + INTERVAL));
        w.hint(Black, Black, t + INTERVAL + PULSE);
        w.note_frame(300, t + 2 * INTERVAL);
        assert!(w.start_probe(t + 2 * INTERVAL));
        w.hint(White, Black, t + 2 * INTERVAL + PULSE);
        w.note_frame(400, t + 3 * INTERVAL);
        assert!(w.start_probe(t + 3 * INTERVAL));
        w.hint(White, Black, t + 3 * INTERVAL + PULSE);
        w.note_frame(500, t + 3 * INTERVAL + 3 * PULSE);
        assert_eq!(w.ready(t + 3 * INTERVAL + 3 * PULSE), Some(White));
        w.switched(t + 3 * INTERVAL + 3 * PULSE);
        assert!(!w.start_probe(t + 4 * INTERVAL));
    }
}
