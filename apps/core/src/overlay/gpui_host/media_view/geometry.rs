//! Native media state rules, independent of WinRT, GPUI and wall-clock access.

const FRESH_MS: u64 = 4_000;
const STALL_GRACE_MS: u64 = 1_750;

pub(super) fn active_source(active: bool, key: &str, sampled: u64, now: u64) -> bool {
    active && !key.is_empty() && sampled != 0 && now.saturating_sub(sampled) <= FRESH_MS
}

/// Reject any in-flight snapshot that predates the press, including an empty
/// one (which has no timeline stamp); do not move the active dot back while
/// the host repicks. A vanished target or timed-out handoff can recover.
pub(super) fn accepts_switch(
    target: &str,
    since: u64,
    started: u64,
    observed: &str,
    target_exists: bool,
    now: u64,
) -> bool {
    started >= since && (target == observed || !target_exists || now.saturating_sub(since) >= 3_000)
}

#[derive(Default)]
pub(super) struct PlaybackClock {
    key: String,
    title: String,
    artist: String,
    playing: bool,
    position: f64,
    at: u64,
    duration: f64,
    floor: u64,
    last_input: f64,
    last_sample: u64,
    last_advance: u64,
    drift: Option<f64>,
}
impl PlaybackClock {
    pub(super) fn sync(
        &mut self,
        key: &str,
        title: &str,
        artist: &str,
        playing: bool,
        position: f64,
        duration: f64,
        sampled: u64,
        now: u64,
    ) {
        if sampled < self.floor || sampled < self.last_sample {
            return;
        }
        let position = if position.is_finite() {
            position.max(0.)
        } else {
            0.
        };
        let sampled = sampled.min(now);
        let new_track = self.key != key || self.title != title || self.artist != artist;
        let shown = self.position(sampled);
        let advance = (position - self.last_input).abs() >= 0.25;
        let jump = (position - shown).abs() > 3.;
        let confirms = self.drift.is_some_and(|p| {
            (p - position).abs() <= 1.5 && (position >= shown || (position - p).abs() >= 0.25)
        });
        let stalled = sampled.saturating_sub(self.last_advance) > STALL_GRACE_MS;
        if new_track || self.playing != playing || !playing || (jump && confirms) {
            self.key = key.to_owned();
            self.title = title.to_owned();
            self.artist = artist.to_owned();
            self.position = position;
            self.at = sampled;
            self.last_advance = sampled;
            self.drift = None;
        } else if jump {
            // A lone old WinRT reply cannot yank the progress rail backwards.
            self.drift = Some(position);
        } else {
            if advance {
                if stalled {
                    self.position = shown.max(position);
                    self.at = sampled;
                }
                self.last_advance = sampled;
            }
            self.drift = None;
        }
        self.last_input = position;
        self.last_sample = sampled;
        self.duration = duration;
        self.playing = playing;
    }
    pub(super) fn position(&self, now: u64) -> f64 {
        let until = now
            .min(self.last_sample.saturating_add(FRESH_MS))
            .min(self.last_advance.saturating_add(STALL_GRACE_MS));
        let advance = if self.playing {
            until.saturating_sub(self.at) as f64 / 1000.
        } else {
            0.
        };
        let pos = (self.position + advance).max(0.);
        if self.duration.is_finite() && self.duration > 0. {
            pos.min(self.duration)
        } else {
            pos
        }
    }
    pub(super) fn seek(&mut self, position: f64, now: u64) {
        self.position = position;
        self.at = now;
        self.floor = now;
        self.last_input = position;
        self.last_sample = now;
        self.last_advance = now;
        self.drift = None;
    }
}
pub(super) fn seek_at(f: f64, lo: f64, hi: f64) -> Option<f64> {
    (f.is_finite() && lo.is_finite() && hi.is_finite() && lo >= 0. && hi > lo)
        .then(|| lo + f.clamp(0., 1.) * (hi - lo))
}
pub(super) fn time_label(pos: f64) -> String {
    let secs = if pos.is_finite() {
        pos.max(0.) as u64
    } else {
        0
    };
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_session_or_stale_owner_leaves_tab_to_search() {
        assert!(!active_source(false, "one", 100, 101));
        assert!(!active_source(true, "", 100, 101));
        assert!(!active_source(true, "one", 100, 5000));
        assert!(!active_source(true, "one", 0, 100));
        assert!(active_source(true, "one", 100, 101));
    }
    #[test]
    fn late_switch_samples_never_reselect_the_old_dot() {
        assert!(!accepts_switch("B", 100, 99, "A", true, 400));
        assert!(!accepts_switch("B", 100, 99, "", false, 400));
        assert!(!accepts_switch("B", 100, 101, "A", true, 400));
        assert!(accepts_switch("B", 100, 101, "B", true, 400));
        assert!(accepts_switch("B", 100, 101, "A", false, 400));
        assert!(accepts_switch("B", 100, 3100, "A", true, 3100));
    }
    #[test]
    fn real_samples_keep_progress_smooth_for_an_entire_track() {
        let mut c = PlaybackClock::default();
        for t in 1..=10u64 {
            c.sync(
                "one",
                "Track",
                "A",
                true,
                t as f64,
                200.,
                t * 1000,
                t * 1000,
            );
            assert_eq!(c.position(t * 1000 + 500), t as f64 + 0.5);
        }
        c.sync("one", "Track", "A", true, 90., 200., 11_000, 11_000);
        assert_eq!(c.position(11_000), 11.);
        c.sync("one", "Track", "A", true, 12., 200., 12_000, 12_000);
        assert_eq!(c.position(12_000), 12.);
    }
    #[test]
    fn stalled_pushes_hold_and_recovery_never_jumps_back() {
        let mut c = PlaybackClock::default();
        for t in 1..=7 {
            c.sync("one", "T", "A", true, 20., 100., t * 1000, t * 1000);
        }
        assert_eq!(c.position(7200), 21.75);
        c.sync("one", "T", "A", true, 21., 100., 8000, 8000);
        assert_eq!(c.position(8500), 22.25);
    }
    #[test]
    fn media_clock_follows_confirmed_sessions_not_pre_seek_pushes() {
        let mut c = PlaybackClock::default();
        c.sync("one", "Track", "A", true, 7., 100., 1000, 1000);
        assert_eq!(c.position(2000), 8.);
        c.seek(30., 2000);
        c.sync("one", "Track", "A", true, 8., 100., 1500, 2300);
        assert_eq!(c.position(3000), 31.);
        c.sync("two", "Track", "A", false, 2., 100., 3100, 3200);
        assert_eq!(c.position(9000), 2.);
    }
    #[test]
    fn media_seek_is_bounded_and_labels_are_finite() {
        assert_eq!(seek_at(0.5, 10., 20.), Some(15.));
        assert_eq!(seek_at(5., 10., 20.), Some(20.));
        assert_eq!(seek_at(f64::NAN, 0., 20.), None);
        assert_eq!(seek_at(1., 0., 0.), None);
        assert_eq!(time_label(66.9), "1:06");
        assert_eq!(time_label(f64::NAN), "0:00");
    }
}
