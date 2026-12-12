//! Visual roles only: these values must never change the AppBar reservation
//! or popup routing. The palette follows the actual surface,
//! not the Windows light/dark preference (Black and White can override it).
pub(super) const CONTROL: f32 = 22.;
pub(super) const CONTROL_W: f32 = 24.;
pub(super) const GROUP_RADIUS: f32 = 7.;
pub(super) const GROUP_TINT: f32 = 0.04;
pub(super) const CLOCK_DIVIDER: f32 = 0.18;
pub(super) const GLYPH: f32 = 12.;
pub(super) const RADIUS: f32 = 6.;
pub(super) const SEARCH_IDLE: f32 = 0.08;
pub(super) const SEARCH_HOVER: f32 = 0.14;
pub(super) const SEARCH_PRESSED: f32 = 0.18;
pub(super) const HAIRLINE: f32 = 0.12;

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
                secondary: 0.80,
                off: 0.60,
                low_battery: 0xa83d18,
                microphone: 0xb85b00,
                camera: 0x15803d,
            }
        } else {
            Self {
                secondary: 0.75,
                off: 0.52,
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
    Control,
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
            Self::On => 0.90,
            Self::Off => tones.off,
            Self::Muted => 0.76,
            Self::Control => 0.85,
        }
    }
    pub(super) fn hover(self) -> f32 {
        // Keep offline distinguishable even while the pointer is over it.
        if matches!(self, Self::Off) { 0.76 } else { 1.0 }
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
    fn small_labels_remain_legible_on_the_actual_opaque_surface_and_all_search_fills() {
        for (light, bg, ink) in [(false, 0x121212, 0xc8c8c8), (true, 0xfafafa, 0x373737)] {
            let tones = Tones::new(light);
            for a in [0., SEARCH_IDLE, SEARCH_HOVER, SEARCH_PRESSED] {
                let fill = blend(ink, bg, a);
                assert!(contrast(blend(ink, fill, tones.secondary), fill) >= 4.5);
            }
            assert!(contrast(tones.low_battery, bg) >= 4.5);
            for dot in [tones.microphone, tones.camera] {
                assert!(contrast(dot, bg) >= 3.0);
            }
            let group = blend(ink, bg, GROUP_TINT);
            assert!(contrast(blend(ink, group, tones.off), group) >= 3.0);
            assert!(contrast(blend(ink, group, tones.secondary), group) >= 4.5);
            assert!(contrast(tones.low_battery, group) >= 4.5);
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
