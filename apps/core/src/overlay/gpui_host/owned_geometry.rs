//! Logical renderer measurements become physical pixels exactly once, for the
//! monitor chosen by this show (not the old window's DPI or the primary screen).
use super::super::model::LauncherEntry;
use super::super::launcher_metrics::{
    INITIAL_HEIGHT, LAUNCHER_BOTTOM_GAP_DIP, MAX_HEIGHT, RESULT_ROW_HEIGHT, WINDOW_WIDTH,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::overlay) struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}
/// The top-level GPUI HWND has its own (DPI- and OS-dependent) non-client
/// insets. The renderer and work-area budget describe *client* pixels.
/// Translate and expand by measured extents, including on negative monitors.
pub(super) fn outer_for_client(target: Rect, outer: Rect, client: Rect) -> Option<Rect> {
    if client.width <= 0 || client.height <= 0 {
        return None;
    }
    let left = client.left.checked_sub(outer.left)?;
    let top = client.top.checked_sub(outer.top)?;
    let extra_width = outer.width.checked_sub(client.width)?;
    let extra_height = outer.height.checked_sub(client.height)?;
    if !(0..=extra_width).contains(&left) || !(0..=extra_height).contains(&top) {
        return None;
    }
    Some(Rect {
        left: target.left.checked_sub(left)?,
        top: target.top.checked_sub(top)?,
        width: target.width.checked_add(extra_width)?,
        height: target.height.checked_add(extra_height)?,
    })
}

pub(super) const SEARCH: f64 = INITIAL_HEIGHT;
/// WebView #media-view: 148-DIP platter plus 20 top and 18 bottom.
pub(super) const MEDIA: f64 = 148. + 20. + 18.;
const CHROME: f64 = SEARCH + 9. + 32. + 40.; // divider/margin, tabs, footer
const MAX_GRID_BODY: f64 = 410.;
pub(super) const WIDTH: f64 = WINDOW_WIDTH;

#[derive(Clone, Copy)]
pub(super) enum BandHeight {
    Tile,
    Full(f64),
}

pub(super) fn grid_height(
    columns: usize,
    tile_height: f64,
    rows: impl Iterator<Item = BandHeight>,
) -> f64 {
    let mut occupied = 0;
    let mut body: f64 = 6.; // grid's vertical padding
    for row in rows {
        match row {
            BandHeight::Tile => {
                if occupied == 0 {
                    body += tile_height;
                }
                occupied = (occupied + 1) % columns.max(1);
            }
            BandHeight::Full(h) => {
                occupied = 0;
                body += h;
            }
        }
        if body >= MAX_GRID_BODY {
            break;
        }
    }
    CHROME + body.min(MAX_GRID_BODY) + 6. // list bottom margin
}

/// The app library owns a scrollable viewport; loading, filtering and
/// paging replace its contents, not the height of the window.
pub(super) fn app_library_height() -> f64 {
    CHROME + MAX_GRID_BODY + 6.
}

pub(super) fn list_height() -> f64 {
    CHROME + 6. * f64::from(RESULT_ROW_HEIGHT) + 12.
}
pub(super) fn filtered_grid_height() -> f64 {
    CHROME + 64.
}
pub(super) fn status_height(lines: usize) -> f64 {
    CHROME + 48. + lines.clamp(1, 16) as f64 * 16.
}

pub(super) fn placement(work: Rect, dpi: u32, desired: f64) -> Option<Rect> {
    if work.width <= 0 || work.height <= 0 || dpi == 0 {
        return None;
    }
    let px = |dip: f64| (dip * f64::from(dpi) / 96.).round() as i32;
    let width = px(WIDTH).clamp(1, work.width);
    let gap = px(LAUNCHER_BOTTOM_GAP_DIP).saturating_add(2);
    let desired = if desired.is_finite() {
        desired.clamp(SEARCH, MAX_HEIGHT)
    } else {
        SEARCH
    };
    // Keep the existing quarter-height anchor except on an exceptionally short work area.
    let dy =
        (work.height / 4).min((work.height.saturating_sub(px(SEARCH)).saturating_sub(gap)).max(0));
    let height = px(desired).clamp(
        1,
        (work.height.saturating_sub(dy).saturating_sub(gap)).max(1),
    );
    Some(Rect {
        left: work.left.saturating_add((work.width - width) / 2),
        top: work.top.saturating_add(dy),
        width,
        height,
    })
}

/// Short directional lift/drop in DIP: enough to read as arriving from the
/// bottom or top edge without a long slide across the screen. The sheet itself
/// still grows from its bottom or top anchor.
pub(super) const REVEAL_TRAVEL_DIP: f64 = 16.0;

/// Translate a settled client rectangle by the short directional travel along
/// the chosen monitor's vertical centreline. Keeping dimensions fixed avoids a
/// first-open resize, changing the lens swap chain extent, and DPI-dependent
/// hit-target changes.
pub(super) fn reveal_placement(
    work: Rect,
    target: Rect,
    entry: LauncherEntry,
    dpi: u32,
    progress: f32,
) -> Rect {
    let travel = ((REVEAL_TRAVEL_DIP * f64::from(dpi) / 96.).round() as i32).max(1);
    let bottom_room = work
        .top
        .saturating_add(work.height)
        .saturating_sub(target.height)
        .saturating_sub(2);
    let start = match entry {
        LauncherEntry::Direct => target.top,
        LauncherEntry::DockAllApps => target
            .top
            .saturating_add(travel)
            .min(bottom_room.max(target.top)),
        LauncherEntry::AppBarSearch => target
            .top
            .saturating_sub(travel)
            .max(work.top)
            .min(target.top),
    };
    let p = f64::from(progress.clamp(0.0, 1.0));
    let top = (f64::from(start) + (f64::from(target.top) - f64::from(start)) * p).round() as i32;
    Rect { top, ..target }
}

/// Reveal a real rounded sheet inside an already-settled client viewport.
/// The owner may travel vertically, but its swap chain and content layout are
/// fixed. All coordinates here are local physical pixels, not screen pixels.
pub(in crate::overlay) fn reveal_sheet(target: Rect, dpi: u32, entry: LauncherEntry, progress: f32) -> Rect {
    anchored_sheet(target, dpi, entry, progress, (160., 32.))
}

/// Match the source control's silhouette without changing the AppBar popup
/// seed shared by the other menus.
pub(super) fn launcher_sheet(work: Rect, target: Rect, dpi: u32, entry: LauncherEntry, progress: f32) -> Rect {
    let seed = match entry {
        LauncherEntry::DockAllApps => (44., 44.),
        LauncherEntry::AppBarSearch if i64::from(work.width) * 96 < 880 * i64::from(dpi) => (92., 24.),
        _ => (120., 24.),
    };
    anchored_sheet(target, dpi, entry, progress, seed)
}

/// Reserve the same symmetric blur padding at both travel endpoints.
/// Otherwise approaching a work-area edge changes the texture dimensions
/// by a few pixels on every tick, reallocating every level of the pyramid.
pub(super) fn motion_clip(work: Rect, settled: Rect, current: Rect, dpi: u32, entry: LauncherEntry) -> (i32, i32, i32, i32) {
    let start = reveal_placement(work, settled, entry, dpi, 0.);
    let top = start.top.min(settled.top).min(current.top) - work.top;
    let bottom = work.top + work.height - start.top.max(settled.top).max(current.top) - current.height;
    let pad = top.min(bottom).max(0);
    (work.left, work.top.max(current.top - pad), work.left + work.width,
        (work.top + work.height).min(current.top + current.height + pad))
}

fn anchored_sheet(target: Rect, dpi: u32, entry: LauncherEntry, progress: f32, seed: (f64, f64)) -> Rect {
    let p = f64::from(progress.clamp(0., 1.));
    let px = |dip: f64| (dip * f64::from(dpi) / 96.).round() as i32;
    let grow = |start: i32, end: i32| {
        let start = start.clamp(1, end);
        (f64::from(start) + f64::from(end - start) * p).round() as i32
    };
    let (width, height) = if entry == LauncherEntry::Direct {
        (target.width, target.height)
    } else {
        (grow(px(seed.0), target.width), grow(px(seed.1), target.height))
    };
    Rect {
        left: (target.width - width) / 2,
        top: if entry == LauncherEntry::DockAllApps { target.height - height } else { 0 },
        width,
        height,
    }
}

/// Interpolate physical rectangles without accumulating frame rounding.
pub(in crate::overlay) fn mix_rect(from: Rect, to: Rect, progress: f32) -> Rect {
    let p = f64::from(progress.clamp(0., 1.));
    let mix = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * p).round() as i32;
    Rect {
        left: mix(from.left, to.left),
        top: mix(from.top, to.top),
        width: mix(from.width, to.width),
        height: mix(from.height, to.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_client_keeps_its_anchor_and_full_size_with_an_asymmetric_frame() {
        let work = Rect {
            left: -1920,
            top: -200,
            width: 1920,
            height: 1040,
        };
        for (dpi, side, top, bottom) in [
            (96, 8, 1, 8),
            (120, 10, 1, 10),
            (144, 12, 2, 12),
            (96, 0, 0, 0),
        ] {
            let target = placement(work, dpi, SEARCH).unwrap();
            let outer = Rect {
                left: 560,
                top: 280,
                width: 760,
                height: 60,
            };
            let client = Rect {
                left: 560 + side,
                top: 280 + top,
                width: 760 - 2 * side,
                height: 60 - top - bottom,
            };
            let actual = outer_for_client(target, outer, client).unwrap();
            assert_eq!(
                (actual.left + side, actual.top + top),
                (target.left, target.top)
            );
            assert_eq!(
                (actual.width - 2 * side, actual.height - top - bottom),
                (784 * dpi as i32 / 96, 64 * dpi as i32 / 96)
            );
        }
    }

    #[test]
    fn gpui_owned_bounds_use_target_dpi_and_taskbar_work_area() {
        for dpi in [96, 120, 144] {
            let work = Rect {
                left: -1920,
                top: -160,
                width: 1920,
                height: 1040,
            };
            let bare = placement(work, dpi, SEARCH).unwrap();
            let list = placement(work, dpi, list_height()).unwrap();
            let tall = placement(work, dpi, 680.).unwrap();
            assert_eq!(bare.width, 784 * dpi as i32 / 96);
            assert_eq!(bare.height, 64 * dpi as i32 / 96);
            assert_eq!(bare.top, 100);
            assert_eq!(bare.left, work.left + (1920 - bare.width) / 2);
            assert_eq!((bare.left, bare.top), (list.left, list.top));
            assert!(tall.height >= list.height);
            assert!(tall.top + tall.height <= work.top + work.height - 20 * dpi as i32 / 96 - 2);
        }
    }
    #[test]
    fn gpui_owner_media_round_trip_keeps_anchor_restores_search_and_respects_dpi() {
        let normal = Rect {
            left: -1920,
            top: -120,
            width: 1920,
            height: 1040,
        };
        let short = Rect {
            height: 270,
            ..normal
        };
        let grid = grid_height(3, 96., std::iter::repeat_n(BandHeight::Tile, 50));
        for dpi in [96, 120, 144] {
            for work in [normal, short] {
                for search in [SEARCH, list_height(), grid] {
                    let before = placement(work, dpi, search).unwrap();
                    let player = placement(work, dpi, MEDIA).unwrap();
                    let after = placement(work, dpi, search).unwrap();
                    let cap = work.top + work.height
                        - before.top
                        - (LAUNCHER_BOTTOM_GAP_DIP * f64::from(dpi) / 96.).round() as i32
                        - 2;
                    assert_eq!(
                        (player.left, player.top, player.width),
                        (before.left, before.top, before.width)
                    );
                    assert_eq!(
                        player.height,
                        ((186. * f64::from(dpi) / 96.).round() as i32).min(cap)
                    );
                    if work == normal {
                        if search == SEARCH {
                            assert!(player.height > before.height);
                        } else {
                            assert!(player.height < before.height);
                        }
                    }
                    assert_eq!(after, before);
                }
            }
        }
    }
    #[test]
    fn app_library_reserves_the_full_grid_viewport_without_losing_the_bottom_gap() {
        let large_grid = grid_height(6, 100., std::iter::repeat_n(BandHeight::Tile, 48));
        assert_eq!(app_library_height(), large_grid);
        assert!(app_library_height() > status_height(1));

        let work = Rect {
            left: -1280,
            top: -40,
            width: 1280,
            height: 680,
        };
        for dpi in [96, 120, 144] {
            let panel = placement(work, dpi, app_library_height()).unwrap();
            let search = placement(work, dpi, SEARCH).unwrap();
            let gap = (LAUNCHER_BOTTOM_GAP_DIP * f64::from(dpi) / 96.).round() as i32 + 2;
            assert_eq!((panel.left, panel.top, panel.width), (search.left, search.top, search.width));
            assert!(panel.height > search.height);
            assert!(panel.top + panel.height <= work.top + work.height - gap);
        }
    }

    #[test]
    fn gpui_owned_short_work_area_clips_inside_and_grid_grows_to_its_cap() {
        use BandHeight::*;
        let work = Rect {
            left: 2000,
            top: 300,
            width: 600,
            height: 270,
        };
        let panel = placement(work, 144, 680.).unwrap();
        assert_eq!(panel.width, 600);
        assert!(panel.top + panel.height <= work.top + work.height - 32);
        assert_eq!(list_height(), 445.);
        assert_eq!(status_height(1), 209.);
        assert_eq!(filtered_grid_height(), 209.);
        assert_eq!(
            grid_height(3, 96., [Tile, Tile, Full(44.), Tile].into_iter()),
            393.
        );
        assert_eq!(
            grid_height(2, 96., std::iter::repeat(Tile).take(1000)),
            561.
        );
        assert_eq!(placement(work, 0, SEARCH), None);
    }
    #[test]
    fn a_close_and_same_geometry_reopen_continue_from_the_sampled_shape() {
        use LauncherEntry::*;
        let work = Rect { left: -1920, top: -160, width: 1920, height: 1040 };
        for dpi in [96, 120, 144] {
            for (entry, desired) in [(DockAllApps, app_library_height()), (AppBarSearch, SEARCH)] {
                let final_client = placement(work, dpi, desired).unwrap();
                let source_client = reveal_placement(work, final_client, entry, dpi, 0.);
                let source_sheet = reveal_sheet(final_client, dpi, entry, 0.);
                let full = reveal_sheet(final_client, dpi, Direct, 1.);
                for start in [0.2, 0.55, 1.] {
                    let from_client = reveal_placement(work, final_client, entry, dpi, start);
                    let from_sheet = reveal_sheet(final_client, dpi, entry, start);
                    assert_eq!(mix_rect(from_client, source_client, 0.), from_client);
                    assert_eq!(mix_rect(from_sheet, source_sheet, 0.), from_sheet);
                    let mut prior = from_sheet;
                    for frame in 0..=10 {
                        let p = (frame as f32 / 10.).powi(3);
                        let client = mix_rect(from_client, source_client, p);
                        let sheet = mix_rect(from_sheet, source_sheet, p);
                        assert_eq!((client.width, client.height), (final_client.width, final_client.height));
                        assert!(client.top >= work.top && client.top + client.height <= work.top + work.height);
                        assert!(sheet.width <= prior.width && sheet.height <= prior.height);
                        // Interpolating independently rounded left/width can differ
                        // by one physical pixel; stay centered exactly at endpoints.
                        assert!((2 * sheet.left + sheet.width - client.width).abs() <= 2);
                        if entry == DockAllApps {
                            assert!((sheet.top + sheet.height - client.height).abs() <= 1);
                        } else { assert_eq!(sheet.top, 0); }
                        // A reopen may start from this exact applied sample.
                        assert_eq!(mix_rect(client, final_client, 0.), client);
                        assert_eq!(mix_rect(sheet, full, 0.), sheet);
                        assert_eq!(mix_rect(client, final_client, 1.), final_client);
                        assert_eq!(mix_rect(sheet, full, 1.), full);
                        prior = sheet;
                    }
                    assert_eq!(prior, source_sheet);
                }
            }
        }
    }

    #[test]
    fn gpui_directional_sources_and_blur_extent_survive_reversal() {
        use LauncherEntry::*;
        for dpi in [96, 120, 144, 192] {
            for width in [800, 1920] {
                let px = |v: i32| (v * dpi as i32 + 48) / 96;
                let work = Rect { left: -px(width), top: -70, width: px(width), height: px(640) };
                for (entry, height) in [(DockAllApps, app_library_height()), (AppBarSearch, SEARCH)] {
                    let full = placement(work, dpi, height).unwrap();
                    let seed = launcher_sheet(work, full, dpi, entry, 0.);
                    let expected = if entry == DockAllApps { 44 } else if width < 880 { 92 } else { 120 };
                    assert_eq!(seed.width, px(expected));
                    let mut padding = None;
                    for tick in (0..=40).chain((0..40).rev()) {
                        let progress = tick as f32 / 40.;
                        let client = reveal_placement(work, full, entry, dpi, progress);
                        let sheet = launcher_sheet(work, full, dpi, entry, progress);
                        let (_, top, _, bottom) = motion_clip(work, full, client, dpi, entry);
                        assert!(top >= work.top && bottom <= work.top + work.height);
                        assert_eq!(client.top - top, bottom - client.top - client.height);
                        assert_eq!(*padding.get_or_insert(client.top - top), client.top - top);
                        assert!((2 * sheet.left + sheet.width - client.width).abs() <= 1);
                        if entry == DockAllApps { assert_eq!(sheet.top + sheet.height, client.height); }
                        else { assert_eq!(sheet.top, 0); }
                    }
                }
            }
        }
    }

    #[test]
    fn directional_reveal_keeps_client_extent_center_and_work_area_at_all_scales() {
        use LauncherEntry::*;
        let work = Rect { left: -1920, top: -160, width: 1920, height: 1040 };
        for dpi in [96, 120, 144] {
            for (entry, desired) in [(DockAllApps, app_library_height()), (AppBarSearch, SEARCH)] {
                let final_rect = placement(work, dpi, desired).unwrap();
                let initial = reveal_placement(work, final_rect, entry, dpi, 0.0);
                let travel = ((REVEAL_TRAVEL_DIP * f64::from(dpi) / 96.).round() as i32).max(1);
                assert_eq!((initial.top - final_rect.top).abs(), travel);
                if entry == DockAllApps { assert!(initial.top >= final_rect.top); }
                else { assert!(initial.top <= final_rect.top); }
                let mut last = initial.top;
                let mut previous = reveal_sheet(final_rect, dpi, entry, 0.);
                assert!(previous.width < final_rect.width && previous.height < final_rect.height);
                for frame in 0..=9 {
                    let p = frame as f32 / 9.;
                    let current = reveal_placement(work, final_rect, entry, dpi, p);
                    assert_eq!((current.left, current.width, current.height), (final_rect.left, final_rect.width, final_rect.height));
                    assert!(current.top >= work.top);
                    assert!(current.top + current.height <= work.top + work.height);
                    if entry == DockAllApps { assert!(current.top <= last); }
                    else { assert!(current.top >= last); }
                    last = current.top;
                    let sheet = reveal_sheet(current, dpi, entry, p);
                    assert!(sheet.width >= previous.width && sheet.height >= previous.height);
                    assert!((2 * sheet.left + sheet.width - current.width).abs() <= 1);
                    assert!(sheet.top >= 0 && sheet.top + sheet.height <= current.height);
                    if entry == DockAllApps {
                        assert_eq!(sheet.top + sheet.height, current.height);
                    } else {
                        assert_eq!(sheet.top, 0);
                    }
                    previous = sheet;
                }
                assert_eq!(reveal_placement(work, final_rect, entry, dpi, 1.0), final_rect);
                assert_eq!(reveal_placement(work, final_rect, Direct, dpi, 0.0), final_rect);
                let full = Rect { left: 0, top: 0, width: final_rect.width, height: final_rect.height };
                assert_eq!(reveal_sheet(final_rect, dpi, entry, 1.), full);
                assert_eq!(reveal_sheet(final_rect, dpi, Direct, 0.), full);
            }
        }
    }

}
