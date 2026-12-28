//! Shared motion tokens and pure easing/tween helpers for the GPUI surfaces.
//! Surfaces decide *whether* to animate (Windows "Show animations", reduced
//! motion, pending/reveal states); this module only supplies the curves and
//! durations so Solid, clipped Acrylic and Live Glass feel identical.
use std::time::{Duration, Instant};

pub(crate) const PRESS: Duration = Duration::from_millis(90);
pub(crate) const ENTRANCE: Duration = Duration::from_millis(140);
pub(crate) const LAUNCHER_REVEAL: Duration = Duration::from_millis(150);
pub(crate) const CONTENT: Duration = Duration::from_millis(135);
pub(crate) const PICKER: Duration = Duration::from_millis(160);
pub(crate) const GEOMETRY: Duration = Duration::from_millis(160);

/// Standard ease-out cubic used by the Lens curvature morph and Dock strip.
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Smooth 0..1 curve shared by directional Launcher geometry and fade. The
/// shallow start keeps the first visible frame from jumping to ~29% like
/// ease-out cubic would, and the reverse uses the same clock.
pub(crate) fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Normalized eased progress for a transition that started at `started`.
/// Returns `(progress, finished)` where `progress` is 1.0 when finished.
pub(crate) fn progress(started: Instant, now: Instant, duration: Duration) -> (f32, bool) {
    let total = duration.as_secs_f32().max(f32::EPSILON);
    let raw = now.saturating_duration_since(started).as_secs_f32();
    let t = (raw / total).clamp(0.0, 1.0);
    let eased = ease_out_cubic(t);
    (if t >= 1.0 { 1.0 } else { eased }, t >= 1.0)
}

/// Linear raw fraction, for quick exits that should not decelerate.
pub(crate) fn linear_progress(started: Instant, now: Instant, duration: Duration) -> (f32, bool) {
    let total = duration.as_secs_f32().max(f32::EPSILON);
    let t = (now.saturating_duration_since(started).as_secs_f32() / total).clamp(0.0, 1.0);
    (t, t >= 1.0)
}

/// A scalar tween (height, width, opacity) with ease-out cubic; retargeting
/// keeps the current sampled value as the new origin.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tween {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) started: Instant,
    pub(crate) duration: Duration,
}

impl Tween {
    pub(crate) fn new(from: f32, to: f32, started: Instant, duration: Duration) -> Self {
        Self { from, to, started, duration }
    }

    pub(crate) fn sample(&self, now: Instant) -> (f32, bool) {
        let (t, done) = progress(self.started, now, self.duration);
        (self.from + (self.to - self.from) * t, done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_is_monotonic_and_settles_exactly() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.25) > 0.25);
        assert!(ease_out_cubic(0.5) > ease_out_cubic(0.25));
        let start = Instant::now();
        let (p, done) = progress(start, start + GEOMETRY / 2, GEOMETRY);
        assert!(p > 0.5 && p < 1.0 && !done);
        let (p, done) = progress(start, start + GEOMETRY, GEOMETRY);
        assert_eq!((p, done), (1.0, true));
    }

    #[test]
    fn tween_samples_between_endpoints_and_finishes_on_target() {
        let start = Instant::now();
        let tween = Tween::new(60.0, 420.0, start, GEOMETRY);
        let (mid, done) = tween.sample(start + GEOMETRY / 2);
        assert!(mid > 60.0 && mid < 420.0 && !done);
        assert_eq!(tween.sample(start + GEOMETRY + Duration::from_millis(1)), (420.0, true));
        let retarget = Tween::new(mid, 180.0, start + GEOMETRY / 2, GEOMETRY);
        assert_eq!(retarget.sample(start + GEOMETRY / 2).0, mid);
    }
}
