//! Measurements in logical pixels, independent of graphics API or display scale.

use std::time::Duration;

pub(super) const IDLE: Duration = Duration::from_millis(1400);
const FADE: Duration = Duration::from_millis(300);
pub(super) const INSET: f32 = 2.;
const MIN_THUMB: f32 = 20.;

#[derive(Clone, Copy, Debug)]
pub(super) struct Track {
    pub(super) viewport: f32,
    pub(super) extent: f32,
    pub(super) thumb: f32,
    pub(super) top: f32,
}

impl Track {
    fn new(viewport: f32, content: f32, offset: f32) -> Option<Self> {
        let extent = content - viewport;
        if viewport <= 2. * INSET || extent <= 0. {
            return None;
        }
        let thumb = (viewport * viewport / content).clamp(MIN_THUMB.min(viewport * 0.8), viewport);
        let top = offset.clamp(0., extent) / extent * (viewport - thumb);
        Some(Self {
            viewport,
            extent,
            thumb,
            top,
        })
    }

    pub(super) fn offset_for_drag(self, pointer_y: f32, grab: f32) -> f32 {
        ((pointer_y - grab) / (self.viewport - self.thumb)).clamp(0., 1.) * self.extent
    }
}

#[derive(Default)]
pub(super) struct Bands {
    /// Includes both endpoints, so the last entry is the total height.
    boundaries: Vec<f32>,
    padding: f32,
}

impl Bands {
    pub(super) fn new(heights: impl Iterator<Item = f32>, padding: f32) -> Self {
        let mut boundaries = vec![0.];
        boundaries.extend(heights.scan(0., |sum, h| {
            *sum += h;
            Some(*sum)
        }));
        Self {
            boundaries,
            padding,
        }
    }

    pub(super) fn track(&self, viewport: f32, index: usize, offset_in_item: f32) -> Option<Track> {
        let &end = self.boundaries.last()?;
        let start = self.boundaries.get(index).copied().unwrap_or(end);
        Track::new(viewport, end + self.padding, start + offset_in_item)
    }

    pub(super) fn offset(&self, y: f32) -> (usize, f32) {
        // GPUI handles grid top/bottom padding when laying out visible bands.
        let i = self
            .boundaries
            .partition_point(|&start| start <= y)
            .saturating_sub(1)
            .min(self.boundaries.len().saturating_sub(2));
        (i, (y - self.boundaries[i]).max(0.))
    }
}

/// No frames are requested before the deadline. Reduced motion skips the
/// interpolated phase, but still allows the same idle interval to read the thumb.
pub(super) fn idle_opacity(age: Duration, animate: bool) -> f32 {
    if age < IDLE {
        return 1.;
    }
    if !animate {
        return 0.;
    }
    (1. - (age - IDLE).as_secs_f32() / FADE.as_secs_f32()).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_scrollbar_maps_mixed_bands_without_measuring_hidden_rows() {
        let bands = Bands::new([22., 96., 96., 32., 44., 64., 96.].into_iter(), 6.);
        let first = bands.track(160., 0, 0.).unwrap();
        assert_eq!(first.top, 0.);
        assert_eq!(first.extent, 296.);
        assert_eq!(bands.offset(118.).0, 2);
        let last_offset = first.offset_for_drag(999., 7.);
        assert_eq!(last_offset, first.extent);
        let logical = bands.offset(last_offset);
        assert_eq!(logical, (5, 6.));
        let last = bands.track(160., logical.0, logical.1).unwrap();
        assert!((last.top + last.thumb - 160.).abs() < 0.001);
        assert_eq!(last.offset_for_drag(-40., 7.), 0.);
        assert!((last.offset_for_drag(last.top + 7., 7.) - last_offset).abs() < 0.001);
    }

    #[test]
    fn gpui_scrollbar_hides_once_at_idle_without_motion_and_fades_only_when_enabled() {
        assert_eq!(idle_opacity(IDLE - Duration::from_millis(1), false), 1.);
        assert_eq!(idle_opacity(IDLE, false), 0.);
        assert_eq!(idle_opacity(IDLE + FADE / 2, true), 0.5);
        assert_eq!(idle_opacity(IDLE + FADE, true), 0.);
    }

    #[test]
    fn gpui_scrollbar_never_appears_for_short_or_collapsed_results() {
        assert!(Track::new(0., 1000., 0.).is_none());
        assert!(Track::new(400., 399., 0.).is_none());
        assert!(Track::new(400., 400., 0.).is_none());
        assert_eq!(Track::new(400., 100_000., 0.).unwrap().thumb, MIN_THUMB);
    }
}
