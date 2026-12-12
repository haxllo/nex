//! Visual roles only: these values must never change the AppBar reservation
//! or popup routing. The palette follows the actual surface,
//! not the Windows light/dark preference (Black and White can override it).
pub(super) const CONTROL: f32 = 24.;
pub(super) const CONTROL_W: f32 = 28.;
pub(super) const GLYPH: f32 = 15.;
pub(super) const RADIUS: f32 = 4.;
pub(super) const HOVER: f32 = 0.075;
pub(super) const PRESSED: f32 = 0.12;
pub(in super::super) fn base_ink(light: bool) -> u32 {
    if light { 0x16181b } else { 0xf1f2f4 }
}
#[derive(Clone, Copy)]
pub(super) struct Tones {
    pub secondary: f32,
    pub off: f32,
    pub low_battery: u32,
    pub microphone: u32,
    pub camera: u32,
}
impl Tones {
    pub(super) fn new(light: bool) -> Self {
        if light {
            Self {
                secondary: 0.86,
                off: 0.74,
                low_battery: 0xa83d18,
                microphone: 0x9c4a00,
                camera: 0x116832,
            }
        } else {
            Self {
                secondary: 0.81,
                off: 0.68,
                low_battery: 0xff8a65,
                microphone: 0xff9f0a,
                camera: 0x30d158,
            }
        }
    }
    pub(super) fn battery_warning(self, percent: u8, charging: bool) -> Option<u32> {
        (percent <= 20 && !charging).then_some(self.low_battery)
    }
}

#[derive(Clone, Copy)]
pub(super) enum StatusInk {
    On,
    Off,
    Muted,
}
impl StatusInk {
    pub(super) fn from_state(on: bool, muted: bool) -> Self {
        if muted {
            Self::Muted
        } else if on {
            Self::On
        } else {
            Self::Off
        }
    }
    pub(super) fn opacity(self, tones: Tones) -> f32 {
        match self {
            Self::On => 1.00,
            Self::Off => tones.off,
            Self::Muted => 0.92,
        }
    }
    pub(super) fn hover(self) -> f32 {
        // Keep offline distinguishable even while the pointer is over it.
        if matches!(self, Self::Off) { 0.82 } else { 1.0 }
    }
}

#[cfg(test)]
mod gpui_bar_appearance_tests {
    use super::*;
    fn blend(fg: u32, bg: u32, alpha: f32) -> u32 {
        let mut out = 0;
        for shift in [16, 8, 0] {
            let chan = |c| ((c >> shift) & 255_u32) as f32;
            out |= ((chan(bg) + alpha * (chan(fg) - chan(bg))).round() as u32) << shift;
        }
        out
    }
    fn luminance(rgb: u32) -> f32 {
        let linear = |shift: u32| {
            let x = ((rgb >> shift) & 255) as f32 / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }
    fn contrast(a: u32, b: u32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    #[test]
    fn enabled_controls_and_small_labels_keep_contrast_through_press() {
        for (light, bg) in [(false, 0x121212), (true, 0xfafafa)] {
            let ink = base_ink(light);
            let tones = Tones::new(light);
            for fill in [0., HOVER, PRESSED].map(|a| blend(ink, bg, a)) {
                for opacity in [
                    tones.secondary,
                    tones.off,
                    StatusInk::Muted.opacity(tones),
                    1.,
                ] {
                    assert!(contrast(blend(ink, fill, opacity), fill) >= 4.5);
                }
                // Dominant menu labels on White should read as ink, not disabled copy.
                assert!(contrast(ink, fill) >= 10.);
            }
            assert!(contrast(tones.low_battery, bg) >= 4.5);
            for dot in [tones.microphone, tones.camera] {
                assert!(contrast(dot, bg) >= 4.5);
            }
        }
    }
    #[test]
    fn muted_is_not_missing_and_a_charging_laptop_is_not_a_low_battery_warning() {
        for light in [true, false] {
            let tones = Tones::new(light);
            let muted = StatusInk::from_state(false, true);
            let absent = StatusInk::from_state(false, false);
            assert!(muted.opacity(tones) > absent.opacity(tones));
            assert!(muted.hover() > absent.hover());
            for percent in [0, 19, 20, 21, 100] {
                assert_eq!(
                    tones.battery_warning(percent, false).is_some(),
                    percent <= 20
                );
                assert_eq!(tones.battery_warning(percent, true), None);
            }
        }
    }
}
