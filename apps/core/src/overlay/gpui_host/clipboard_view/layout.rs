//! Four-column CSS-like sparse auto-placement. Bands end only where no tile
//! crosses the edge; a virtual list can paint/measure them independently.
use crate::overlay::model::TileSize;

pub(super) const GAP: f32 = 8.;
pub(super) const COLS: usize = 4;

#[derive(Debug)]
pub(super) struct Tile {
    pub col: usize,
    pub columns: usize,
    row: usize,
    rows: usize,
    pub y: f32,
    pub height: f32,
    pub band: usize,
}
#[derive(Default)]
pub(super) struct Layout {
    pub tiles: Vec<Tile>,
    pub bands: Vec<(std::ops::Range<usize>, f32)>,
    pub height: f32,
}

impl Layout {
    pub fn pack(sizes: impl Iterator<Item = TileSize>) -> Self {
        let mut layout = Self::default();
        let (mut row, mut col) = (0, 0);
        let mut heights = Vec::<f32>::new();
        let mut occupied_until = [0; COLS];
        for size in sizes {
            let (columns, rows) = match size {
                TileSize::Small => (1, 1),
                TileSize::Medium => (2, 1),
                TileSize::Large => (2, 2),
            };
            loop {
                if col + columns > COLS {
                    row += 1;
                    col = 0;
                }
                if occupied_until[col..col + columns]
                    .iter()
                    .all(|&end| end <= row)
                {
                    break;
                }
                col += 1;
            }
            occupied_until[col..col + columns].fill(row + rows);
            heights.resize(heights.len().max(row + rows), 40.);
            if size == TileSize::Medium {
                heights[row] = 90.;
            }
            layout.tiles.push(Tile {
                col,
                columns,
                row,
                rows,
                y: 0.,
                height: 0.,
                band: 0,
            });
            col += columns;
        }
        // First accommodate single-track tiles, then spanners. Don't impose a
        // 90px row on an entirely short-text history.
        for tile in &layout.tiles {
            if tile.rows == 2 {
                let a = tile.row;
                let extra = ((180. - GAP - heights[a] - heights[a + 1]) / 2.).max(0.);
                heights[a] += extra;
                heights[a + 1] += extra;
            }
        }
        let mut tops = vec![0.];
        for h in heights {
            tops.push(tops.last().copied().unwrap() + h + GAP);
        }
        let mut start = 0;
        let mut end_row = 0;
        let mut band_row = 0;
        for (i, tile) in layout.tiles.iter_mut().enumerate() {
            if i > 0 && tile.row >= end_row {
                layout
                    .bands
                    .push((start..i, tops[tile.row] - tops[band_row]));
                start = i;
                band_row = tile.row;
            }
            end_row = end_row.max(tile.row + tile.rows);
            tile.band = layout.bands.len();
            tile.y = tops[tile.row] - tops[band_row];
            tile.height = tops[tile.row + tile.rows] - tops[tile.row] - GAP;
        }
        layout.height = *tops.last().unwrap();
        if start < layout.tiles.len() {
            layout
                .bands
                .push((start..layout.tiles.len(), tops[end_row] - tops[band_row]));
        }
        layout
    }

    /// Left/right follow reading order. Up/down go to the nearest track in
    /// that direction, preferring a tile which overlaps the current column.
    pub fn vertical(&self, i: usize, down: bool) -> Option<usize> {
        let a = self.tiles.get(i)?;
        self.tiles
            .iter()
            .enumerate()
            .filter_map(|(index, b)| {
                let d = if down {
                    b.row.checked_sub(a.row + a.rows)?
                } else {
                    a.row.checked_sub(b.row + b.rows)?
                };
                let overlap = a.col < b.col + b.columns && b.col < a.col + a.columns;
                let dx = (2 * a.col + a.columns).abs_diff(2 * b.col + b.columns);
                Some(((d, !overlap, dx, index), index))
            })
            .min_by_key(|(k, _)| *k)
            .map(|(_, i)| i)
    }
}

/// Largest centered crop with the destination aspect. Dimensions are nonzero.
pub(super) fn cover_crop(w: u32, h: u32, target_w: u32, target_h: u32) -> (u32, u32, u32, u32) {
    let wide = u64::from(w) * u64::from(target_h);
    let tall = u64::from(h) * u64::from(target_w);
    if wide > tall {
        let inner = ((tall + u64::from(target_h / 2)) / u64::from(target_h)) as u32;
        let inner = inner.clamp(1, w);
        ((w - inner) / 2, 0, inner, h)
    } else {
        let inner = ((wide + u64::from(target_w / 2)) / u64::from(target_w)) as u32;
        let inner = inner.clamp(1, h);
        (0, (h - inner) / 2, w, inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TileSize::*;
    #[test]
    fn cover_crop_centers_portrait_landscape_and_square_sources() {
        assert_eq!(cover_crop(512, 256, 100, 100), (128, 0, 256, 256));
        assert_eq!(cover_crop(256, 512, 350, 175), (0, 192, 256, 128));
        assert_eq!(cover_crop(256, 256, 100, 50), (0, 64, 256, 128));
        assert_eq!(cover_crop(512, 256, 180, 90), (0, 0, 512, 256));
        assert_eq!(cover_crop(1, 512, 350, 90), (0, 255, 1, 1));
        assert_eq!(cover_crop(512, 1, 1, 90), (255, 0, 1, 1));
    }
    #[test]
    fn bento_mixed_spans_and_keyboard() {
        let l =
            Layout::pack([Small, Small, Medium, Large, Medium, Small, Small, Large].into_iter());
        assert_eq!(
            l.tiles.iter().map(|t| (t.col, t.row)).collect::<Vec<_>>(),
            [
                (0, 0),
                (1, 0),
                (2, 0),
                (0, 1),
                (2, 1),
                (2, 2),
                (3, 2),
                (0, 3)
            ]
        );
        assert_eq!(
            l.bands.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
            [0..3, 3..7, 7..8]
        );
        assert!(l.tiles[3].height >= 180.);
        assert_eq!(l.tiles[0].height, 90.);
        assert_eq!(l.vertical(2, true), Some(4));
        assert_eq!(l.vertical(6, false), Some(4));
        assert_eq!(l.vertical(0, false), None);
    }
    #[test]
    fn short_history_and_long_history_keep_independent_bands() {
        assert!(Layout::pack([].into_iter()).bands.is_empty());
        let l = Layout::pack(std::iter::repeat_n(Small, 500));
        assert_eq!(l.bands.len(), 125);
        assert_eq!(l.tiles[499].band, 124);
        assert_eq!(l.height, 125. * 48.);
    }
}
