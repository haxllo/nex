//! Reveal the settled HWND, including its lower material, with the same
//! physical-pixel interpolation as Launcher. The layout never chases the clip.
use super::{Band, Menu, Page, center, motion, win};
use crate::overlay::{
    gpui_host::owned_geometry::{Rect, mix_rect, reveal_sheet},
    model::LauncherEntry,
    refraction::live::{MAX_SHEETS, Sheet},
};
use std::time::Instant;

pub(super) struct Reveal {
    seed: Rect,
    origin: Option<usize>,
    started: Option<Instant>,
}

fn target(band: Band) -> Rect {
    Rect {
        left: 0,
        top: 0,
        width: band.w,
        height: band.h,
    }
}

impl Reveal {
    pub(super) fn strip(band: Band, anchor: i32) -> Self {
        let mut seed = reveal_sheet(target(band), band.dpi, LauncherEntry::AppBarSearch, 0.);
        seed.left = (anchor - seed.width / 2).clamp(0, band.w - seed.width);
        Self {
            seed,
            origin: None,
            started: None,
        }
    }

    fn sample(&mut self, band: Band, ready: bool, now: Instant) -> (Rect, f32, bool) {
        let (t, done) = if ready {
            motion::progress(*self.started.get_or_insert(now), now, motion::GEOMETRY)
        } else {
            (0., false)
        };
        (mix_rect(self.seed, target(band), t), t, done)
    }
}

fn optics(tiles: [center::Tile; MAX_SHEETS]) -> [Sheet; MAX_SHEETS] {
    tiles.map(|t| Sheet {
        x: t.x,
        y: t.y,
        w: t.w,
        h: t.h,
        radius_dip: t.radius,
    })
}

impl Menu {
    pub(super) fn optical_sheets(&self) -> Option<[Sheet; MAX_SHEETS]> {
        self.bento().map(optics)
    }

    pub(super) fn change_route(&mut self, from: Page, to: Page) {
        let b = self.band;
        let tiles = center::home_tiles(b.w, b.h, b.dpi);
        let home = to == Page::Home;
        let changed = tiles.is_some() && (from == Page::Home) != home;
        if changed {
            let hwnd = self
                .lifetime
                .hwnd
                .load(std::sync::atomic::Ordering::Acquire);
            let next = tiles.filter(|_| home).map(optics);
            // One publication per page, never one capture/crop per animation frame.
            let reused = self.motion
                && self
                    .optic
                    .as_mut()
                    .is_some_and(|optic| optic.retarget(hwnd, (b.x, b.y, b.w, b.h), b.dpi, next));
            if !reused {
                if let Some(old) = self.optic.take() {
                    old.stop();
                }
                self.optical_attempted = false;
                self.reveal_wait = None;
                self.ink_transition = Default::default();
            }
        }
        self.reveal = self.motion.then(|| {
            let origin = if home { from } else { to }.origin();
            let seed = if changed {
                tiles.zip(origin).map(|(tiles, i)| tiles[i].bounds())
            } else {
                // Sound ↔ Mixer share a sheet. Retarget a rapid second
                // navigation at its last visible extent, without a restart.
                self.mask
                    .filter(|m| !m.home && m.progress < 1000)
                    .map(|m| m.bounds)
            }
            .unwrap_or_else(|| {
                let mut r = target(b);
                r.height -= r.height / 10;
                r
            });
            Reveal {
                seed,
                origin,
                started: None,
            }
        });
    }

    pub(super) fn present_mask(&mut self, hwnd: isize, ready: bool, now: Instant) -> (f32, bool) {
        if self.done || !win::owned(hwnd, self.lifetime.token) {
            return (1., false);
        }
        let home = self.bento().is_some();
        let (bounds, t, done, origin) = if let Some(reveal) = self.reveal.as_mut() {
            let (bounds, t, done) = reveal.sample(self.band, ready, now);
            (bounds, t, done, reveal.origin)
        } else {
            (target(self.band), 1., true, None)
        };
        let mask = win::Mask {
            home,
            bounds,
            progress: (1000. * t).round() as u16,
            origin: origin.filter(|_| !done),
        };
        if self.mask != Some(mask) {
            win::post_menu_region(hwnd, self.lifetime.token, mask);
            self.mask = Some(mask);
        }
        if done {
            self.reveal = None;
        }
        (0.55 + 0.45 * t, ready && !done)
    }
}

#[cfg(test)]
mod gpui_appbar_morph_tests {
    use super::*;

    #[test]
    fn reveal_waits_for_qualification_and_lands_exactly_at_each_dpi() {
        for dpi in [96, 120, 144, 192] {
            let b = Band {
                x: -1700,
                y: 40,
                w: 308 * dpi / 96,
                h: 416 * dpi / 96,
                dpi: dpi as u32,
            };
            for anchor in [-10, b.w / 2, b.w + 10] {
                let mut r = Reveal::strip(b, anchor);
                let now = Instant::now();
                let (seed, _, _) = r.sample(b, false, now);
                assert!(seed.left >= 0 && seed.left + seed.width <= b.w && seed.top == 0);
                let ready = now + motion::GEOMETRY;
                assert_eq!(r.sample(b, true, ready), (seed, 0., false));
                let (mid, t, _) = r.sample(b, true, ready + motion::GEOMETRY / 2);
                assert!(t > 0.5 && mid.height > seed.height && mid.height < b.h);
                assert_eq!(
                    r.sample(b, true, ready + motion::GEOMETRY),
                    (target(b), 1., true)
                );
            }
        }
    }
}
