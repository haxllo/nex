//! DIP measurements shared by popup sizing and GPUI painting. Every full
//! row and divider meets the same content rail, even under keyboard focus.
use super::menu_model::Row;

// Maintain a 16 DIP text rail across the compact command and status lists.
pub(super) const FRAME: f32 = 12.;
pub(super) const INSET: f32 = 4.;
pub(super) const GAP: f32 = 8.;
pub(super) const SMALL_GAP: f32 = 4.;
pub(super) const RADIUS: f32 = 10.;
/// Floating bento card metrics: cards keep the original row footprint while
/// each tile insets vertically inside it, leaving a 2 DIP gap above and below.
pub(super) const CARD_GAP: f32 = 4.;
pub(super) const CARD_RADIUS: f32 = 10.;
pub(super) const BUTTON: f32 = 34.;
pub(super) const ROW: f32 = 34.;
pub(super) const DEVICE: f32 = 40.;
pub(super) const ICON_SLOT: f32 = 26.;
pub(super) const SLIDER: f32 = 58.;
pub(super) const HEADING: f32 = 26.;
// Reserve an invisible stroke when not selected. Label, slider and focus
// geometry stay still as users switch from pointer to keyboard.
pub(super) const STROKE: f32 = 1.;
pub(super) const TARGET_PAD: f32 = INSET - STROKE;
pub(super) const SEPARATOR: f32 = SMALL_GAP * 2. + STROKE;
const CHROME: f32 = FRAME * 2. + BUTTON + SEPARATOR;

pub(super) fn height(row: &Row) -> f32 {
    if row.level.is_some() {
        SLIDER
    } else if row.heading {
        HEADING
    } else {
        if row.meta.is_some() { 44. } else { ROW }
    }
}

pub(super) fn list_height(row: &Row, device: bool, secondary: bool) -> f32 {
    if device {
        DEVICE
    } else if secondary {
        44.
    } else {
        height(row)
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
    fn direct_outputs_and_mixer_have_one_consistent_back_route() {
        use super::super::{Choice, Page};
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
        let expanded = Page::Outputs.panel(&machine, false);
        let heights: Vec<_> = expanded
            .rows
            .iter()
            .filter_map(|row| {
                let device = row.checked || matches!(row.choice, Some(Choice::Device { .. }));
                device.then(|| list_height(row, device, row.meta.is_some()))
            })
            .collect();
        assert_eq!(heights, vec![DEVICE; 3]);
        assert_eq!(expanded.rows[0].choice, Some(Choice::Navigate(Page::Home)));
        assert_eq!(expanded.rows.iter().filter(|r| r.checked).count(), 1);
        assert!(
            expanded
                .rows
                .iter()
                .any(|r| r.choice == Some(Choice::Navigate(Page::Mixer)))
        );
        assert!(
            Page::Mixer
                .panel(&machine, false)
                .rows
                .iter()
                .any(|r| r.choice == Some(Choice::Navigate(Page::Outputs)))
        );
    }
    #[test]
    fn home_tiles_cover_each_control_without_overlap_at_supported_scales() {
        use super::super::super::center::{HOME_HEIGHT, HOME_WIDTH, TILE_COUNT, home_tiles};
        for dpi in [96, 120, 144, 192] {
            let px = |n| (n * dpi as i32 + 48) / 96;
            for height in [HOME_HEIGHT, 372] {
                let (w, h) = (px(HOME_WIDTH), px(height));
                let tiles = home_tiles(w, h, dpi).expect("supported bento");
                assert_eq!(tiles.len(), TILE_COUNT);
                for (i, a) in tiles.iter().enumerate() {
                    assert!(a.w > 0 && a.h > 0 && a.x + a.w <= w as u32 && a.y + a.h <= h as u32);
                    for b in tiles.iter().skip(i + 1) {
                        assert!(
                            a.x + a.w < b.x
                                || b.x + b.w < a.x
                                || a.y + a.h < b.y
                                || b.y + b.h < a.y
                        );
                    }
                }
                assert_eq!(tiles[0].x, tiles[2].x);
                assert_eq!(tiles[1].h, tiles[0].h);
                assert_eq!(tiles[3].y + tiles[3].h, h as u32);
                assert_eq!(tiles[2].w, w as u32);
            }
            assert!(home_tiles(px(280), px(HOME_HEIGHT), dpi).is_none());
            assert!(home_tiles(px(HOME_WIDTH), px(320), dpi).is_none());
        }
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
        assert_eq!(natural_height(&rows), 67 + 26 + 58 + 9 + 34);
    }
}
