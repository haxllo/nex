//! Visual roles only: these values must never change the AppBar reservation
//! or popup routing. The palette follows the actual surface,
//! not the Windows light/dark preference (Black and White can override it).
pub(super) const WALLPAPER_SCRIM: f32 = 0.72;
pub(super) const CONTROL: f32 = 24.;
pub(super) const RADIUS: f32 = 4.;
pub(super) const HOVER: f32 = 0.075;
pub(super) const PRESSED: f32 = 0.12;
pub(in super::super) fn base_ink(light: bool) -> u32 {
    if light { 0x16181b } else { 0xf1f2f4 }
}
#[derive(Clone, Copy)]
pub(super) struct Tones {
    pub off: f32,
    pub low_battery: u32,
    pub microphone: u32,
    pub camera: u32,
}
impl Tones {
    pub(super) fn new(light: bool) -> Self {
        if light {
            Self {
                off: 0.74,
                low_battery: 0xa83d18,
                microphone: 0x9c4a00,
                camera: 0x116832,
            }
        } else {
            Self {
                off: 0.68,
                low_battery: 0xff8a65,
                microphone: 0xff9f0a,
                camera: 0x30d158,
            }
        }
    }
    // Use stronger status inks on the scrim: busy wallpaper is not a fixed
    // neutral fill. Keep the meaning of indicator colors and disabled state.
    pub(super) fn on_wallpaper(light: bool) -> Self {
        if light {
            Self {
                off: 0.90,
                low_battery: 0x52200f,
                microphone: 0x482800,
                camera: 0x06371b,
            }
        } else {
            Self {
                off: 0.92,
                low_battery: 0xffd9c9,
                microphone: 0xffe5b8,
                camera: 0xc5ffcd,
            }
        }
    }
    pub(super) fn battery_warning(self, percent: u8, charging: bool) -> Option<u32> {
        (percent <= 20 && !charging).then_some(self.low_battery)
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
                for opacity in [tones.off, 1.] {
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
    fn wallpaper_strip_ink_holds_over_opposite_luminance_even_when_pressed() {
        for light in [true, false] {
            let ink = base_ink(light);
            let tones = Tones::on_wallpaper(light);
            let base = if light { 0xffffff } else { 0 };
            for wallpaper in [0, 0xffffff, 0xff00ff, 0x00ff7f] {
                let surface = blend(base, wallpaper, WALLPAPER_SCRIM);
                for fill in [0., HOVER, PRESSED].map(|a| blend(ink, surface, a)) {
                    for text in [
                        ink,
                        blend(ink, fill, tones.off),
                        tones.low_battery,
                        tones.microphone,
                        tones.camera,
                    ] {
                        assert!(contrast(text, fill) >= 4.5, "{text:x} on {fill:x}");
                    }
                }
            }
        }
    }
    #[test]
    fn disconnected_is_distinct_and_charging_is_not_a_low_battery_warning() {
        for light in [true, false] {
            let tones = Tones::new(light);
            assert!(tones.off < 1.0);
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
