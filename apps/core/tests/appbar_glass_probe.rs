//! AppBar source calibration (#524). Not linked into Nex. This cannot prove
//! refraction, frame latency, or support on any other display/driver.
#[cfg(windows)]
#[path = "appbar_glass_probe/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "appbar_glass_probe/gpu.rs"]
mod gpu;
#[cfg(windows)]
#[path = "appbar_glass_probe/source.rs"]
mod source;

const COLS: u32 = 8;
const PHASES: u32 = 4;
const FRONT: u32 = 4;
const POPUP: u32 = 1;
const WITNESS: u32 = 2;

#[derive(Clone, Copy)]
struct Layout {
    width: u32,
    height: u32,
    band: u32,
}
impl Layout {
    fn new(width: u32, height: u32, dpi: u32) -> Option<Self> {
        if !(96..=480).contains(&dpi) || width < 640 {
            return None;
        }
        let band = (30 * dpi + 48) / 96;
        (height >= 6 * band).then_some(Self {
            width,
            height,
            band,
        })
    }

    // Synthetic strip, shorter inset popup, then a permanently exposed
    // witness row. All coordinates are physical and monitor-relative.
    fn row(self, row: u32) -> (u32, u32, u32, u32) {
        match row {
            0 => (0, 0, self.width, self.band),
            POPUP => (self.width / 4, self.band, self.width / 2, 2 * self.band),
            WITNESS => (0, 4 * self.band, self.width, self.band),
            _ => unreachable!(),
        }
    }
    fn probe(self, row: u32, column: u32) -> (u32, u32) {
        let (x, y, w, h) = self.row(row);
        (x + (2 * column + 1) * w / (2 * COLS), y + h / 2)
    }
}

// Eight different colours, none black. Shift *every* cell at each
// transition. The witness identifies the phase even if both foreground
// rows are opaque, missing or masked. RGB order, not a packed BGRA pixel.
fn colour(row: u32, column: u32, seed: u32) -> [u8; 3] {
    let code = (column + 2 * row + seed) % COLS;
    [1, 2, 4].map(|mask| if code & mask != 0 { 184 } else { 72 })
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Mark {
    Front,
    Background,
    Black,
    Mixed,
}
impl Mark {
    fn decode(value: u32) -> Self {
        match value {
            1 => Self::Front,
            2 => Self::Background,
            3 => Self::Black,
            _ => Self::Mixed,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Observation {
    strip: Mark,
    popup: Mark,
}
impl Observation {
    // A queued frame from an earlier phase isn't a measurement of this one.
    // Never retry a *fresh* mismatch to manufacture a good result.
    fn decode(phase: u32, word: u32) -> Option<Self> {
        (phase < PHASES && word >> 8 == phase + 1).then(|| Self {
            strip: Mark::decode((word >> 4) & 15),
            popup: Mark::decode(word & 15),
        })
    }
    fn expected(phase: u32) -> Self {
        let expected = if matches!(phase, 1 | 2) {
            Mark::Background
        } else {
            Mark::Front
        };
        Self {
            strip: expected,
            popup: expected,
        }
    }
}

#[test]
fn markers_are_distinct_and_in_bounds_for_laptop_scales() {
    for (dpi, height) in [(96, 30), (120, 38), (144, 45)] {
        let layout = Layout::new(1920, 1080, dpi).unwrap();
        assert_eq!(layout.band, height);
        for row in 0..=WITNESS {
            let (x, y, w, h) = layout.row(row);
            for col in 0..COLS {
                let (px, py) = layout.probe(row, col);
                assert!(px > x && px < x + w && py > y && py < y + h);
                assert!(px < layout.width && py < layout.height);
                for phase in 0..PHASES {
                    assert_ne!(colour(row, col, phase), colour(row, col, FRONT));
                    assert_ne!(
                        colour(row, col, phase),
                        colour(row, col, (phase + 1) % PHASES)
                    );
                }
            }
        }
    }
    assert!(Layout::new(1920, 1080, 0).is_none());
    assert!(Layout::new(640, 100, 144).is_none());
}

#[test]
fn only_live_behind_pixels_between_two_visible_foregrounds_qualify() {
    for (phase, result) in [0x111, 0x222, 0x322, 0x411].into_iter().enumerate() {
        let phase = phase as u32;
        let expected = Observation::expected(phase);
        assert_eq!(Observation::decode(phase, result), Some(expected));
        for stale in [0, result ^ 0x100, result ^ 0x200] {
            assert_eq!(Observation::decode(phase, stale), None);
        }
        for wrong in [0x13, 0x32, 0x44, 0x12, 0x21, 0x00] {
            let observed = Observation::decode(phase, ((phase + 1) << 8) | wrong);
            assert_ne!(observed, Some(expected));
        }
    }
}

// Neither 'cargo test' nor a blanket '--ignored' run can start capture.
#[cfg(windows)]
#[test]
#[ignore = "explicit consent; disposable, single-monitor Windows desktop only"]
fn desktop_source() {
    if std::env::var("NEX_ALLOW_SYNTHETIC_GLASS_PROBE").as_deref() != Ok("1") {
        panic!("NOT RUN: monitor calibration requires explicit opt-in");
    }
    desktop::calibrate().expect("no usable calibration; do not enable a renderer");
}
