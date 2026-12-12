//! A receipt belongs to one generation and actual physical reservation, never
//! to a free-standing "glass live" flag.
use std::time::{Duration, Instant};
/// DXGI sets LastPresentTime to zero for pointer-only updates. Carry forward
/// the last real pixel-change QPC for this duplication, not pointer time or the
/// CPU's acquire time. Stamp the held mirror only when its GPU copy is issued.
#[derive(Default)]
pub(crate) struct FrameStamp {
    pub pixels: i64,
    pub mirror: i64,
}
impl FrameStamp {
    pub(crate) fn acquire(&mut self, present: i64) {
        self.pixels = self.pixels.max(present);
    }
    pub(crate) fn copied(&mut self) {
        self.mirror = self.pixels;
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) struct Key {
    pub owner: isize,
    pub content: isize,
    pub token: usize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dpi: u32,
}
impl Key {
    pub(super) fn crop(
        self,
        origin: (i32, i32),
        output: (u32, u32),
        unrotated: bool,
    ) -> Option<(u32, u32)> {
        if !unrotated || self.w <= 0 || self.h <= 0 || self.w > 16384 || self.h > 2048 {
            return None;
        }
        let (x, y) = (
            i64::from(self.x) - i64::from(origin.0),
            i64::from(self.y) - i64::from(origin.1),
        );
        (x >= 0
            && y >= 0
            && x + i64::from(self.w) <= i64::from(output.0)
            && y + i64::from(self.h) <= i64::from(output.1))
        .then_some((x as _, y as _))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    pub light: bool,
    pub ink: u8,
}
impl Palette {
    /// Start from the existing native ink, strengthening toward black or white
    /// by the same bounded, backdrop-derived ramp the page receives.
    pub(crate) fn colour(self) -> u32 {
        let mix = u32::from(self.ink.min(100));
        let channel = if self.light {
            55 * (100 - mix) / 100
        } else {
            200 + 55 * mix / 100
        };
        channel * 0x010101
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Pending,
    Ready(Palette),
    Failed,
}
#[derive(Clone, Copy, Debug)]
enum State {
    Pending,
    Ready(Palette, Instant),
    Failed,
}
pub(super) struct Receipt(State);
impl Receipt {
    pub(super) fn new() -> Self {
        Self(State::Pending)
    }
    pub(super) fn fail(&mut self) {
        self.0 = State::Failed;
    }
    pub(super) fn present(&mut self, p: Palette, now: Instant) {
        if !matches!(self.0, State::Failed) {
            self.0 = State::Ready(p, now);
        }
    }
    pub(super) fn pulse(&mut self, now: Instant) {
        if let State::Ready(p, _) = self.0 {
            self.0 = State::Ready(p, now);
        }
    }
    pub(super) fn status(&self, now: Instant) -> Status {
        match self.0 {
            State::Pending => Status::Pending,
            State::Ready(p, t) if now.saturating_duration_since(t) < Duration::from_secs(3) => {
                Status::Ready(p)
            }
            _ => Status::Failed,
        }
    }
}
#[cfg(test)]
mod gpui_native_lens_policy_tests {
    use super::*;
    fn key() -> Key {
        Key {
            owner: 5,
            content: 9,
            token: 1,
            x: -1920,
            y: 30,
            w: 1920,
            h: 45,
            dpi: 144,
        }
    }
    #[test]
    fn pointer_only_acquire_cannot_make_pre_exclusion_pixels_fresh() {
        let mut q = FrameStamp::default();
        q.acquire(15);
        q.copied();
        q.acquire(0);
        assert_eq!(q.pixels, 15);
        q.acquire(21);
        q.acquire(0);
        assert_eq!(q.mirror, 15);
        q.copied();
        assert_eq!(q.mirror, 21);
        assert_eq!(FrameStamp::default().mirror, 0); // a new duplication inherits no evidence
    }
    #[test]
    fn captured_contrast_ramp_is_bounded_and_strengthens_toward_the_right_pole() {
        assert_eq!(
            Palette {
                light: false,
                ink: 0
            }
            .colour(),
            0xc8c8c8
        );
        assert_eq!(
            Palette {
                light: true,
                ink: 0
            }
            .colour(),
            0x373737
        );
        assert_eq!(
            Palette {
                light: false,
                ink: 255
            }
            .colour(),
            0xffffff
        );
        assert_eq!(
            Palette {
                light: true,
                ink: 100
            }
            .colour(),
            0
        );
    }
    #[test]
    fn checks_actual_reserved_band_at_each_dpi_and_negative_origin() {
        for (dpi, h) in [(96, 30), (120, 38), (144, 45)] {
            assert_eq!(
                Key { dpi, h, ..key() }.crop((-1920, 0), (1920, 1080), true),
                Some((0, 30))
            );
        }
    }
    #[test]
    fn no_partial_crops_no_rotated_or_foreign_outputs() {
        let k = key();
        assert!(k.crop((0, 0), (1920, 1080), true).is_none());
        assert!(k.crop((-1920, 0), (1919, 1080), true).is_none());
        assert!(k.crop((-1920, 0), (1920, 1080), false).is_none());
        assert!(
            Key { x: i32::MAX, ..k }
                .crop((i32::MIN, 0), (u32::MAX, 1080), true)
                .is_none()
        );
    }
    #[test]
    fn pulse_cannot_present_missing_frame_or_resurrect_device_failure() {
        let mut r = Receipt::new();
        let now = Instant::now();
        let p = Palette {
            light: true,
            ink: 88,
        };
        r.pulse(now);
        assert_eq!(r.status(now), Status::Pending);
        r.present(p, now);
        assert_eq!(r.status(now), Status::Ready(p));
        assert_eq!(r.status(now + Duration::from_secs(4)), Status::Failed);
        r.fail();
        r.pulse(now);
        r.present(p, now);
        assert_eq!(r.status(now), Status::Failed);
    }
}
