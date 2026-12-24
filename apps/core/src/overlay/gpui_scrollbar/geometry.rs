//! Measurements in logical pixels, independent of graphics API or display scale.

use std::time::{Duration, Instant};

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

    fn total_height(&self) -> f32 {
        self.boundaries.last().copied().unwrap_or(0.) + self.padding
    }

    pub(super) fn pixel_offset(&self, index: usize, offset_in_item: f32) -> f32 {
        let end = self.boundaries.last().copied().unwrap_or(0.);
        self.boundaries.get(index).copied().unwrap_or(end) + offset_in_item
    }

    pub(super) fn max_scroll(&self, viewport: f32) -> f32 {
        (self.total_height() - viewport).max(0.)
    }

    pub(super) fn bounds(&self, band: usize) -> Option<(f32, f32)> {
        Some((*self.boundaries.get(band)?, *self.boundaries.get(band + 1)?))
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

    /// Target pixel offset that fully reveals `band`, or `None` if it already
    /// is. Mirrors GPUI's reveal math, including the grid's bottom padding.
    pub(super) fn reveal_target(&self, band: usize, viewport: f32, current: f32) -> Option<f32> {
        if viewport <= 0. {
            return None;
        }
        let (start, end) = self.bounds(band)?;
        if start < current {
            Some(start)
        } else if end + self.padding > current + viewport {
            Some((end + self.padding - viewport).max(0.))
        } else {
            None
        }
    }
}

/// Transitions of #list's scrollbar-color. Real movement over the list
/// and actual scrolling both renew the deadline; idle wheel attempts do not.
#[derive(Clone, Copy)]
pub(super) struct Activity {
    pub(super) last: Instant,
    reveal_start: Instant,
    reveal_from: f32,
}

impl Activity {
    /// A captured thumb stays fully visible until after release, however
    /// long the pointer was held stationary.
    pub(super) fn shown(now: Instant) -> Self {
        Self {
            last: now,
            reveal_start: now,
            reveal_from: 1.,
        }
    }

    pub(super) fn renew(previous: Option<Self>, now: Instant, animate: bool) -> Self {
        if let Some(active) = previous
            && now.duration_since(active.last) < IDLE
        {
            return Self {
                last: now,
                ..active
            };
        }
        Self {
            last: now,
            reveal_start: now,
            reveal_from: previous.map_or(0., |old| old.sample(now, animate).0),
        }
    }

    /// Opacity and whether another frame is needed. No idle frame loop.
    pub(super) fn sample(self, now: Instant, animate: bool) -> (f32, bool) {
        let age = now.duration_since(self.last);
        if age >= IDLE {
            let leaving = age - IDLE;
            if !animate || leaving >= FADE {
                return (0., false);
            }
            return (1. - ease(leaving), true);
        }
        let entering = now.duration_since(self.reveal_start);
        if !animate || entering >= FADE || self.reveal_from >= 1. {
            return (1., false);
        }
        (
            self.reveal_from + (1. - self.reveal_from) * ease(entering),
            true,
        )
    }
}

// CSS 'ease': solve x(t) on cubic-bezier(.25,.1,.25,1), then evaluate y(t).
fn ease(elapsed: Duration) -> f32 {
    let x = elapsed.as_secs_f32() / FADE.as_secs_f32();
    let mut t = x;
    for _ in 0..5 {
        t -= (((t - 0.75) * t + 0.75) * t - x) / ((3. * t - 1.5) * t + 0.75);
    }
    ((-1.7 * t + 2.4) * t + 0.3) * t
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
    fn gpui_scrollbar_matches_webview_reveal_idle_and_interrupted_fade() {
        let start = Instant::now();
        let active = Activity::renew(None, start, true);
        assert_eq!(active.sample(start, true), (0., true));
        let middle = start + FADE / 2;
        let (alpha, needs_frame) = active.sample(middle, true);
        assert!(needs_frame && (alpha - 0.8024).abs() < 0.001);
        let renewed = Activity::renew(Some(active), middle, true);
        assert_eq!(renewed.sample(middle, true), (alpha, true));
        assert_eq!(renewed.sample(start + FADE, true), (1., false));
        let fading = middle + IDLE + FADE / 2;
        let (alpha, _) = renewed.sample(fading, true);
        assert!((alpha - 0.1976).abs() < 0.001);
        assert_eq!(
            Activity::renew(Some(renewed), fading, true).sample(fading, true),
            (alpha, true)
        );
        assert_eq!(renewed.sample(middle + IDLE + FADE, true), (0., false));
        assert_eq!(Activity::shown(fading).sample(fading, true), (1., false));
        assert_eq!(active.sample(start, false), (1., false));
        assert_eq!(active.sample(start + IDLE, false), (0., false));
    }

    #[test]
    fn gpui_scrollbar_reveals_bands_without_overscrolling() {
        let bands = Bands::new([40., 96., 96., 32.].into_iter(), 6.);
        assert_eq!(bands.bounds(1), Some((40., 136.)));
        assert_eq!(bands.pixel_offset(2, 12.), 148.);
        assert_eq!(bands.max_scroll(160.), 110.);
        assert_eq!(bands.reveal_target(0, 160., 0.), None);
        assert_eq!(bands.reveal_target(1, 160., 0.), None);
        assert_eq!(bands.reveal_target(2, 160., 0.), Some(78.));
        assert_eq!(bands.reveal_target(3, 160., 0.), Some(110.));
        assert_eq!(bands.reveal_target(1, 160., 100.), Some(40.));
        assert_eq!(bands.reveal_target(2, 160., 78.), None);
        assert_eq!(bands.reveal_target(0, 0., 0.), None);
    }

    #[test]
    fn gpui_scrollbar_never_appears_for_short_or_collapsed_results() {
        assert!(Track::new(0., 1000., 0.).is_none());
        assert!(Track::new(400., 399., 0.).is_none());
        assert!(Track::new(400., 400., 0.).is_none());
        assert_eq!(Track::new(400., 100_000., 0.).unwrap().thumb, MIN_THUMB);
    }
}
