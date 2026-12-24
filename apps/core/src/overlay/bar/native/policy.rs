//! Responsive decisions use the AppBar's real DPI, not the primary display.
pub(super) const SIDE_INSET: f32 = 10.;

pub(super) fn supported_width(pixels: i32, dpi: u32) -> bool {
    dpi >= 96 && i64::from(pixels) * 96 >= 680 * i64::from(dpi)
}

pub(super) const TIME_CAP: i32 = 110;
pub(super) const DATE_CAP: i32 = 122;
pub(super) const BUTTON: i32 = 30;
pub(super) const POWER: i32 = 38;
pub(super) const PRIVACY: i32 = 26;
pub(super) const RIGHT_CONTROLS: i32 = BUTTON * 4 + POWER + PRIVACY * 2 + 7 * 2;

pub(super) struct CenterLayout {
    pub date: bool,
    pub search: i32,
    pub time_cap: i32,
}

// Reserve the larger of both lanes, including the widest time and date,
// charging meter, privacy indicators and direct sound/network targets.
pub(super) fn center_layout(width: i32, dpi: u32) -> CenterLayout {
    let units = i64::from(width) * 96 / i64::from(dpi.max(96));
    let search = if units >= 880 { 120 } else { 92 };
    // On compact displays let the status lane borrow unused app-title
    // space while retaining a readable clock and every action.
    let lane = ((units as i32 - search) / 2 - SIDE_INSET as i32).max(RIGHT_CONTROLS + 92);
    let date = units >= 1080;
    let available = lane - RIGHT_CONTROLS - 16 - if date { DATE_CAP + 8 } else { 0 };
    CenterLayout {
        date,
        search,
        time_cap: available.clamp(0, TIME_CAP),
    }
}

#[cfg(test)]
mod gpui_bar_layout_tests {
    use super::*;
    #[test]
    fn unsupported_shell_bands_reserve_nothing_instead_of_clipping_controls() {
        for dpi in [96, 120, 144, 192] {
            let edge = 680 * dpi / 96;
            assert!(supported_width(edge, dpi as u32));
            assert!(!supported_width(edge - 1, dpi as u32));
        }
        assert!(!supported_width(1920, 0));
    }

    #[test]
    fn device_changes_never_displace_search() {
        for dpi in [96, 120, 144, 192] {
            for dip in 680..=1920 {
                let layout = center_layout(dip * dpi / 96, dpi as u32);
                let clock = layout.time_cap + 16 + if layout.date { DATE_CAP + 8 } else { 0 };
                let lane = (dip - layout.search) / 2 - SIDE_INSET as i32;
                let left = BUTTON + 1 + 12 + 150;
                let right = clock + RIGHT_CONTROLS;
                assert!(layout.time_cap >= 76);
                assert!(lane * 2 >= left + right, "{dip} DIP at {dpi} DPI");
            }
            let compact = center_layout(800 * dpi / 96, dpi as u32);
            assert!(!compact.date && compact.search == 92);
            let desktop = center_layout(1280 * dpi / 96, dpi as u32);
            assert!(desktop.date && desktop.search == 120 && desktop.time_cap == TIME_CAP);
        }
    }
}
