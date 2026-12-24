//! Physical placement for a separate popup HWND; never enlarge the shell lease.
//! All right/bottom edges are exclusive, including on negative-origin monitors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Anchor {
    Start,
    End,
}

pub(super) fn place(
    strip: Rect,
    work: Rect,
    edge: i32,
    dpi: u32,
    height: i32,
    alignment: Anchor,
    width: i32,
) -> Option<Rect> {
    if !(0..=10_000).contains(&edge)
        || dpi == 0
        || strip.w <= 0
        || strip.h <= 0
        || work.w <= 0
        || work.h <= 0
    {
        return None;
    }
    let dip = |n: i32| i32::try_from((i64::from(n) * i64::from(dpi) + 48) / 96).ok();
    let gap = dip(4)?;
    let x0 = work.x.checked_add(gap)?;
    let x1 = work.x.checked_add(work.w)?.checked_sub(gap)?;
    let y = strip.y.checked_add(strip.h)?.checked_add(gap)?.max(work.y);
    let available_h = work
        .y
        .checked_add(work.h)?
        .checked_sub(gap)?
        .checked_sub(y)?;
    let h = dip(height)?.min(available_h);
    let w = dip(width)?.min(x1.checked_sub(x0)?);
    // If not even a few usable rows fit, leave the tested presenter in charge.
    if w < dip(150)? || h < dip(100)? {
        return None;
    }
    let anchor = i64::from(strip.x) + (i64::from(strip.w) * i64::from(edge) + 5000) / 10_000;
    let anchor = match alignment {
        Anchor::Start => anchor,
        Anchor::End => anchor - i64::from(w),
    };
    let x = i32::try_from(anchor).ok()?.clamp(x0, x1.checked_sub(w)?);
    Some(Rect { x, y, w, h })
}

pub(super) fn step(current: Option<usize>, count: usize, forward: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match current.filter(|i| *i < count) {
        None if forward => 0,
        None => count - 1,
        Some(i) if forward => (i + 1) % count,
        Some(0) => count - 1,
        Some(i) => i - 1,
    })
}
#[cfg(test)]
mod gpui_menu_policy_tests {
    use super::*;
    #[test]
    fn anchors_follow_the_pressed_control_at_every_dpi() {
        for dpi in [96, 120, 144] {
            let strip = Rect {
                x: -1920,
                y: -73,
                w: 1920,
                h: (30 * dpi as i32 + 48) / 96,
            };
            let work = Rect {
                x: -1920,
                y: strip.y + strip.h,
                w: 1920,
                h: 640,
            };
            let first = place(strip, work, 100, dpi, 284, Anchor::Start, 244).unwrap();
            let clock = place(strip, work, 9900, dpi, 430, Anchor::End, 350).unwrap();
            assert_eq!(clock.x + clock.w, -19);
            assert_eq!(first.x, -1901);
            assert_eq!(first.y, work.y + (4 * dpi as i32 + 48) / 96);
            let right = place(strip, work, 8000, dpi, 284, Anchor::End, 306).unwrap();
            assert_eq!(right.x + right.w, -384);
            let last = place(strip, work, 10000, dpi, 284, Anchor::Start, 244).unwrap();
            assert!(last.x + last.w <= -(4 * dpi as i32 + 48) / 96);
            assert!(last.y + last.h <= work.y + work.h);
        }
    }
    #[test]
    fn all_panel_widths_share_the_calendar_right_edge() {
        let dpi = 96;
        let strip = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 30,
        };
        let work = Rect {
            x: 0,
            y: 30,
            w: 1920,
            h: 1000,
        };
        let right = work.x + work.w - 4;
        for width in [244, 306, 308, 350] {
            let r = place(strip, work, 10_000, dpi, 300, Anchor::End, width).unwrap();
            assert_eq!(r.x + r.w, right, "width {width}");
        }
    }

    #[test]
    fn refuses_invalid_or_unusable_areas_and_clamps_height() {
        let strip = Rect {
            x: 0,
            y: 0,
            w: 900,
            h: 30,
        };
        let work = Rect {
            x: 0,
            y: 30,
            w: 900,
            h: 180,
        };
        assert_eq!(
            place(strip, work, 0, 96, 320, Anchor::Start, 244)
                .unwrap()
                .h,
            172
        );
        assert!(
            place(
                strip,
                Rect { h: 20, ..work },
                0,
                96,
                320,
                Anchor::Start,
                244
            )
            .is_none()
        );
        assert!(place(strip, work, 10001, 96, 320, Anchor::Start, 244).is_none());
    }
    #[test]
    fn keyboard_selects_only_real_rows_wraps_and_skips_separators() {
        assert_eq!(step(None, 3, true), Some(0));
        assert_eq!(step(None, 3, false), Some(2));
        assert_eq!(step(Some(2), 3, true), Some(0));
        assert_eq!(step(Some(0), 3, false), Some(2));
        assert_eq!(step(Some(0), 0, true), None);
        assert_eq!(step(Some(8), 2, true), Some(0));
    }
}

pub(super) const TRAY_COLUMNS: usize = 4;

/// App choices precede the footer actions. Scroll by rendered row, not slot.
pub(super) fn tray_line(index: usize, apps: usize) -> usize {
    if index < apps {
        index / TRAY_COLUMNS
    } else {
        apps.div_ceil(TRAY_COLUMNS) + index - apps
    }
}

pub(super) fn tray_vertical(index: usize, apps: usize, down: bool) -> Option<usize> {
    match (down, index) {
        (false, i) if i == apps && apps > 0 => Some(apps - 1),
        (false, i) if i < apps && i >= TRAY_COLUMNS => Some(i - TRAY_COLUMNS),
        (true, i) if i < apps => {
            let next_line = (i / TRAY_COLUMNS + 1) * TRAY_COLUMNS;
            Some(if next_line >= apps {
                apps
            } else {
                (i + TRAY_COLUMNS).min(apps - 1)
            })
        }
        _ => None,
    }
}

#[test]
fn six_tray_apps_share_two_lines_and_reach_the_footer() {
    assert_eq!(
        (0..8).map(|i| tray_line(i, 6)).collect::<Vec<_>>(),
        [0, 0, 0, 0, 1, 1, 2, 3]
    );
    assert_eq!(tray_vertical(3, 6, true), Some(5));
    assert_eq!(tray_vertical(5, 6, true), Some(6));
    assert_eq!(tray_vertical(6, 6, false), Some(5));
    assert_eq!(tray_vertical(5, 6, false), Some(1));
}
