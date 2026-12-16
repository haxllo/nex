//! Launcher results-grid geometry. One band is a GPUI virtual-list item:
//! either a row of app tiles or one full-width result, heading or status.
//! In list mode all results occupy a full-width band.

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

// Match the WebView's repeat(auto-fill, minmax(104px, 1fr)) and scrollbar gutter.
pub(super) const MIN_TILE_WIDTH: f32 = 104.0;
pub(super) const SIDE_INSET: f32 = 6.0;
pub(super) const PANEL_FRAME: f32 = 1.0;
pub(super) const SCROLLBAR_GUTTER: f32 = 10.0;
pub(super) const TILE_HEIGHT: f32 = 100.0;

/// The GPUI frame consumes one DIP of the WebView's 6 DIP list padding.
pub(super) fn band_insets(reserve_gutter: bool) -> (f32, f32) {
    let inset = SIDE_INSET - PANEL_FRAME;
    (inset, inset + if reserve_gutter { SCROLLBAR_GUTTER } else { 0.0 })
}

pub(super) fn columns(content_width: f32) -> usize {
    (((content_width - SCROLLBAR_GUTTER) / MIN_TILE_WIDTH) as usize).max(1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Band {
    /// Positions in the filtered index array, not indices into the host snapshot.
    pub(super) slots: Range<usize>,
    pub(super) tiles: bool,
    pub(super) selectable: bool,
}

pub(super) fn bands(
    tile_candidates: impl IntoIterator<Item = (bool, bool)>,
    columns: usize,
) -> Vec<Band> {
    let mut bands: Vec<Band> = Vec::new();
    for (slot, (tile_candidate, selectable)) in tile_candidates.into_iter().enumerate() {
        let tile = columns > 0 && tile_candidate;
        if tile
            && let Some(band) = bands.last_mut()
            && band.tiles
            && band.slots.len() < columns
        {
            band.slots.end += 1;
        } else {
            bands.push(Band {
                slots: slot..slot + 1,
                tiles: tile,
                selectable,
            });
        }
    }
    bands
}

pub(super) fn locate(bands: &[Band], slot: usize) -> Option<usize> {
    let band = bands.partition_point(|band| band.slots.end <= slot);
    (band < bands.len()).then_some(band)
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Left,
    Right,
    Up,
    Down,
}

pub(super) fn step(bands: &[Band], current: Option<usize>, direction: Direction) -> Option<usize> {
    use Direction::*;
    let Some((slot, row)) = current
        .and_then(|slot| locate(bands, slot).map(|row| (slot, row)))
        .filter(|&(_, row)| bands[row].selectable)
    else {
        return bands
            .iter()
            .find(|band| band.selectable)
            .map(|band| band.slots.start);
    };
    let here = &bands[row].slots;
    match direction {
        Left if slot > here.start => Some(slot - 1),
        Right if slot + 1 < here.end => Some(slot + 1),
        Left | Up => {
            let previous = bands[..row].iter().rev().find(|band| band.selectable)?;
            Some(match direction {
                Left => previous.slots.end - 1,
                _ => (previous.slots.start + slot - here.start).min(previous.slots.end - 1),
            })
        }
        Right | Down => {
            let next = bands[row + 1..].iter().find(|band| band.selectable)?;
            Some(match direction {
                Right => next.slots.start,
                _ => (next.slots.start + slot - here.start).min(next.slots.end - 1),
            })
        }
    }
}

/// Turn GPUI's wrap position into explicit, independently clipped label
/// lines. If the width lands within a grapheme, move that whole glyph to the
/// second line rather than cutting an emoji or a combining mark in half.
pub(super) fn tile_title_lines(title: &str, first_break: Option<usize>) -> (&str, Option<&str>) {
    let title = title.trim();
    let Some(first_break) = first_break.filter(|&index| index > 0 && index < title.len()) else {
        return (title, None);
    };
    let split = title
        .grapheme_indices(true)
        .take_while(|&(index, _)| index <= first_break)
        .last()
        .map_or(0, |(index, _)| index);
    if split == 0 {
        return (title, None);
    }
    let (first, rest) = title.split_at(split);
    let rest = rest.trim_start();
    (first.trim_end(), (!rest.is_empty()).then_some(rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Direction::*;

    #[test]
    fn gpui_list_mode_keeps_separate_rows_and_the_selected_result_after_reflow() {
        let candidates = [
            (false, false),
            (true, true),
            (true, true),
            (true, true),
            (false, true),
        ];
        let list = bands(candidates, 0);
        let grid = bands(candidates, 3);
        assert_eq!(list.len(), candidates.len());
        assert!(
            list.iter()
                .enumerate()
                .all(|(slot, band)| !band.tiles && band.slots == (slot..slot + 1))
        );
        assert!(grid[1].tiles);
        assert_eq!(locate(&grid, 3), Some(1));
        assert_eq!(locate(&list, 3), Some(3));
        assert_eq!(step(&list, Some(1), Up), None);
        assert_eq!(step(&list, Some(1), Down), Some(2));
    }

    #[test]
    fn gpui_grid_tile_labels_keep_word_boundaries_and_unmodified_short_names() {
        assert_eq!(tile_title_lines("Discord", None), ("Discord", None));
        assert_eq!(
            tile_title_lines("Debuggable Package Manager", Some("Debuggable ".len())),
            ("Debuggable", Some("Package Manager"))
        );
    }

    #[test]
    fn gpui_grid_tile_labels_never_split_an_emoji_cluster() {
        let title = "A 👩‍💻 Tools";
        assert_eq!(
            tile_title_lines(title, Some("A 👩".len())),
            ("A", Some("👩‍💻 Tools"))
        );
    }

    #[test]
    fn gpui_result_band_excludes_the_webview_gutter_and_its_inner_padding() {
        // #list measured at width 760: row 6..744, gutter 750..760.
        for scale in [1., 1.25, 1.5] {
            let (left, right) = band_insets(true);
            assert_eq!((PANEL_FRAME + left) * scale, 6. * scale);
            let row_end = 760. - PANEL_FRAME - right;
            assert_eq!(row_end * scale, 744. * scale);
            assert_eq!((760. - SCROLLBAR_GUTTER - row_end) * scale, 6. * scale);
            let (_, short_right) = band_insets(false);
            assert_eq!((760. - PANEL_FRAME - short_right) * scale, 754. * scale);
        }
    }

    #[test]
    fn gpui_grid_columns_fit_logical_width_and_reserve_the_gutter() {
        assert_eq!(columns(0.0), 1);
        assert_eq!(columns(321.0), 2);
        assert_eq!(columns(322.0), 3);
        assert_eq!(columns(560.0 - 2.0 * SIDE_INSET), 5);
        assert_eq!(columns(760.0 - 2.0 * SIDE_INSET), 7);
        assert_eq!(
            columns(super::super::launcher_metrics::WINDOW_WIDTH as f32 - 2.0 * SIDE_INSET),
            7
        );
        assert_eq!(TILE_HEIGHT, 100.0);
    }

    #[test]
    fn gpui_grid_flushes_partial_tile_rows_before_full_width_items() {
        let shape = bands(
            [
                (true, true),
                (true, true),
                (false, false),
                (false, true),
                (true, true),
            ],
            3,
        );
        assert_eq!(
            shape
                .iter()
                .map(|band| (band.slots.clone(), band.tiles))
                .collect::<Vec<_>>(),
            [(0..2, true), (2..3, false), (3..4, false), (4..5, true)]
        );
    }

    #[test]
    fn gpui_grid_navigation_wraps_horizontally_and_clamps_vertically() {
        let shape = bands(
            (0..8).map(|slot| match slot {
                5 => (false, false),
                6 => (false, true),
                _ => (true, true),
            }),
            3,
        );
        assert_eq!(step(&shape, Some(2), Down), Some(4));
        assert_eq!(step(&shape, Some(4), Down), Some(6));
        assert_eq!(step(&shape, Some(2), Right), Some(3));
        assert_eq!(step(&shape, Some(3), Left), Some(2));
        assert_eq!(step(&shape, Some(7), Right), None);
        assert_eq!(step(&shape, Some(0), Up), None);
        assert_eq!(step(&shape, Some(5), Down), Some(0));
        assert_eq!(step(&bands([(false, false)], 3), None, Down), None);
        assert_eq!(step(&[], None, Right), None);
    }

    #[test]
    fn gpui_grid_reflow_keeps_the_snapshot_index() {
        let visible = [0, 3, 5, 7, 12, 15];
        let slot = visible.binary_search(&12).unwrap();
        let wide = bands([(true, true); 6], 3);
        let narrow = bands([(true, true); 6], 2);
        assert_eq!(locate(&wide, slot), Some(1));
        assert_eq!(locate(&narrow, slot), Some(2));
        assert_eq!(visible[slot], 12);
    }
}
