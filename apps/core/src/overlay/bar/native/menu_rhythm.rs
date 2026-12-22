//! DIP measurements shared by popup sizing and GPUI painting. Every full
//! row and divider meets the same content rail, even under keyboard focus.
use super::menu_model::Row;

// Match the Launcher's airy rhythm: the content rail stays at 16 DIP, rows
// are 40 DIP with the Launcher's 8 DIP radius, and the frame breathes more.
pub(super) const FRAME: f32 = 10.;
pub(super) const INSET: f32 = 6.;
pub(super) const GAP: f32 = 10.;
pub(super) const SMALL_GAP: f32 = 4.;
pub(super) const RADIUS: f32 = 8.;
/// Floating bento card metrics: cards keep the original row footprint while
/// each tile insets vertically inside it, leaving a 2 DIP gap above and below.
pub(super) const CARD_GAP: f32 = 4.;
pub(super) const CARD_RADIUS: f32 = 10.;
pub(super) const BUTTON: f32 = 34.;
pub(super) const ROW: f32 = 40.;
pub(super) const DOUBLE: f32 = ROW * 2.;
pub(super) const SLIDER: f32 = 58.;
pub(super) const HEADING: f32 = 26.;
// Reserve an invisible stroke when not selected. Label, slider and focus
// geometry stay still as users switch from pointer to keyboard.
pub(super) const STROKE: f32 = 1.;
pub(super) const TARGET_PAD: f32 = INSET - STROKE;
pub(super) const SEPARATOR: f32 = SMALL_GAP * 2. + STROKE;
const CHROME: f32 = FRAME * 2. + BUTTON + SEPARATOR;
pub(super) const CONTROLS_HEIGHT: i32 = (CHROME + 3. * DOUBLE + SEPARATOR) as i32;

pub(super) fn height(row: &Row) -> f32 {
    if row.level.is_some() {
        SLIDER
    } else if row.heading {
        HEADING
    } else {
        ROW
    }
}

/// Size a simple menu from exactly the same metrics as its rows. Center and
/// Calendar keep fixed windows; their longer content scrolls in place.
pub(super) fn natural_height(rows: &[Row]) -> i32 {
    rows.iter().fold(CHROME, |sum, row| {
        sum + height(row) + if row.separator { SEPARATOR } else { 0. }
    }) as i32
}

#[cfg(test)]
mod gpui_popup_rhythm_tests {
    use super::*;
    #[test]
    fn rows_and_dividers_land_on_the_content_rail_at_every_scale() {
        for dpi in [96, 120, 144] {
            let px = |dip: f32| (dip * dpi as f32 / 96.).round() as i32;
            let rail = px(FRAME + INSET);
            assert_eq!(rail, px(FRAME + STROKE + TARGET_PAD));
            assert_eq!(rail, dpi / 6);
            assert_eq!(px(ROW), (dpi as f32 * ROW / 96.).round() as i32);
            assert_eq!(px(BUTTON), (dpi as f32 * BUTTON / 96.).round() as i32);
        }
    }
    #[test]
    fn three_outputs_fit_in_the_same_window_as_the_overview() {
        use super::super::Page;
        use crate::{audio_mixer::AudioDevice, status::Status};
        let machine = Status {
            output_devices: (0..3)
                .map(|index| AudioDevice {
                    id: index.to_string(),
                    name: "Fixture".into(),
                    active: index == 0,
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(CONTROLS_HEIGHT, 312);
        let expanded = Page::Outputs.panel(&machine, false);
        let outputs = &expanded.rows[Page::Outputs.header_len()..];
        assert_eq!(outputs.len(), 6);
        assert_eq!(natural_height(outputs), CONTROLS_HEIGHT);
        let summary = Page::Home.panel(&machine, false);
        let controls = &summary.rows[Page::Home.header_len()..];
        assert!(controls.iter().all(|row| row.meta.is_some()));
        let rules = controls.iter().filter(|row| row.separator).count();
        assert_eq!(
            CHROME + controls.len() as f32 * DOUBLE + rules as f32 * SEPARATOR,
            CONTROLS_HEIGHT as f32
        );
    }
    #[test]
    fn natural_height_counts_rules_headings_and_real_slider_height() {
        let rows = [
            Row::heading("Output"),
            Row {
                level: Some(77),
                ..Row::new("Level", "", None)
            },
            Row {
                separator: true,
                ..Row::new("Settings", "", None)
            },
        ];
        assert_eq!(natural_height(&rows), 63 + 26 + 58 + 9 + 40);
    }
}
