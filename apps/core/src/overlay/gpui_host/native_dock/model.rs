//! Logical geometry shared by native Dock layout and its Win32 owner.
//! Keep the All apps rail fixed; only the running-app row can scroll.
pub(super) const STRIP: f32 = 48.;
pub(super) const BOTTOM_GAP: f32 = 6.;
pub(super) const RESERVE_GAP: f32 = 6.;
pub(super) const BUTTON: f32 = 40.;
pub(super) const GAP: f32 = 2.;
pub(super) const ART: f32 = 28.;
pub(super) const RADIUS: f32 = STRIP / 2.;
pub(super) const PAD: f32 = 6.;
pub(super) const LIBRARY: f32 = 40.;
pub(super) const SEPARATOR_GAP: f32 = 6.;
pub(super) const EMPTY_WIDTH: f32 = 96.;
pub(super) const ROW: f32 = 32.;
pub(super) const HEADER: f32 = 36.;
pub(super) const PICKER_PADDING: f32 = 12.;
/// Hover label gap above the strip; the open menu itself has no gap.
pub(super) const PICKER_GAP: f32 = 8.;
/// The quick-settings pill is its own island right of the strip, never part
/// of it: same height, separated by one gap, panel anchored to its edge.
pub(super) const PILL_W: f32 = 140.;
pub(super) const PILL_GAP: f32 = 6.;
pub(super) const PANEL_W: f32 = 384.;
/// Rows of popup height always reserved for the quick panel, so opening it
/// never resizes the client (the same rule as the app menu reservation).
pub(super) const QUICK_RESERVE_ROWS: usize = 16;
/// The quick surface paints a 1px border on each side; page heights reserve
/// it so inner content is never clipped by the border box.
pub(super) const PANEL_BORDER: f32 = 2.;
const MAX_WIDTH: f32 = 1024.;

pub(super) fn strip_width(groups: usize) -> f32 {
    let track = if groups == 0 {
        EMPTY_WIDTH
    } else {
        BUTTON * groups as f32 + GAP * groups.saturating_sub(1) as f32
    };
    2. * (PAD + 1.) + LIBRARY + 1. + 2. * SEPARATOR_GAP + track
}

/// Width a strip can actually occupy in the work area, in DIP.
pub(super) fn clamped_width(width: f32, work_w: f32) -> f32 {
    width.min(MAX_WIDTH).min((work_w - 12.).max(1.))
}

/// Keep room for window actions even when the app track is compact.
pub(super) fn menu_width() -> f32 {
    strip_width(2).max(164.)
}

/// Running-app strip width transition, in seconds.
pub(super) const MOTION: f32 = 0.16;

pub(super) fn motion_ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(3)
}

/// Slot offset (DIP) from the start of the running-app track.
pub(super) fn slot_offset(index: usize) -> f32 {
    index as f32 * (BUTTON + GAP)
}

/// Visual offset from a slot's settled position while it slides from the
/// previous track offset.
pub(super) fn slot_slide(from: f32, to: f32, eased: f32) -> f32 {
    (from - to) * (1. - eased)
}

/// A width transition the view samples on each frame. Pure so the timing
/// and layout math stay testable without a window.
#[derive(Clone, Copy)]
pub(super) struct WidthMotion {
    pub(super) from: f32,
    pub(super) to: f32,
    pub(super) started: std::time::Instant,
}

impl WidthMotion {
    /// (width in DIP, eased progress, finished)
    pub(super) fn sample(self, now: std::time::Instant) -> (f32, f32, bool) {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        let t = (elapsed / MOTION).clamp(0., 1.);
        let eased = motion_ease(t);
        (self.from + (self.to - self.from) * eased, eased, t >= 1.)
    }
}

/// Use the same physical-pixel offset for paint and hit testing. The strip
/// is centered first; widening the containing HWND must not center it again.
pub(super) fn strip_offset_px(window_width: i32, strip_width: i32) -> i32 {
    (window_width - strip_width).max(0) / 2
}

pub(super) fn dock_left_px(work_left: i32, work_width: i32, window_width: i32, strip_width: i32) -> i32 {
    work_left + strip_offset_px(work_width, strip_width)
        - strip_offset_px(window_width, strip_width)
}

/// A cheap foreground observation, independent of a running-window scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WindowOwner(pub isize, pub u32, pub u32);

pub(super) fn is_foreground(foreground: Option<WindowOwner>, target: WindowOwner) -> bool {
    foreground == Some(target)
}

pub(super) fn size(groups: usize, rows: usize, work_w: f32, work_h: f32) -> (f32, f32) {
    let strip = strip_width(groups);
    let width = if rows == 0 {
        strip
    } else {
        strip.max(menu_width())
    };
    let popup = if rows == 0 {
        0.
    } else {
        (HEADER + ROW * rows as f32 + PICKER_PADDING + 2.)
            .min((work_h - STRIP - 12.).max(0.))
            .min(work_h / 2.)
    };
    (
        clamped_width(width, work_w),
        (STRIP + popup).min((work_h - 6.).max(1.)),
    )
}

/// A delayed hover belongs to one icon and one visible Dock generation.
pub(super) fn hover_ready(
    epoch: u32,
    current: u32,
    explicit: bool,
    pending: Option<&str>,
    path: &str,
    windows: usize,
) -> bool {
    epoch == current && !explicit && pending == Some(path) && windows > 1
}

/// A delayed click can close the old picker, never its successor.
pub(super) fn picker_should_dismiss(current: u64, dismissed: u64) -> bool {
    current != 0 && current <= dismissed
}

/// Outside time is continuous. Crossing the click-through gap is fine
/// provided the pointer reaches either surface within the grace period.
#[derive(Default)]
pub(super) struct PickerExit(Option<std::time::Instant>);

impl PickerExit {
    pub(super) fn expired(&mut self, now: std::time::Instant, inside: bool) -> bool {
        if inside {
            self.0 = None;
            return false;
        }
        now.saturating_duration_since(*self.0.get_or_insert(now))
            >= std::time::Duration::from_millis(250)
    }
}

/// Only a release on the same control, window identity, button and
/// presentation can complete a press. A recycled slot cannot inherit it.
pub(super) struct Press<T>(Option<(u32, u8, T)>);
impl<T> Default for Press<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T: PartialEq> Press<T> {
    pub(super) fn start(&mut self, epoch: u32, button: u8, target: T) {
        self.0 = Some((epoch, button, target));
    }
    pub(super) fn finish(&mut self, epoch: u32, button: u8, target: &T) -> bool {
        self.0
            .take()
            .is_some_and(|(e, b, t)| e == epoch && b == button && t == *target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_marker_follows_current_focus_without_reusing_window_identity() {
        let old = WindowOwner(10, 20, 30);
        let current = WindowOwner(11, 20, 30);
        assert!(is_foreground(Some(old), old));
        assert!(!is_foreground(None, old)); // launcher or no foreground
        assert!(!is_foreground(Some(current), old));
        assert!(is_foreground(Some(current), current));
        assert!(!is_foreground(Some(WindowOwner(11, 21, 30)), current));
        assert!(!is_foreground(Some(WindowOwner(11, 20, 31)), current));
    }

    #[test]
    fn width_transition_settles_on_the_target_and_slides_slots_to_rest() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let motion = WidthMotion { from: 209., to: 117., started: start };
        assert_eq!(motion.sample(start), (209., 0., false));
        let (mid, eased, done) = motion.sample(start + Duration::from_millis(90));
        assert!(mid < 209. && mid > 117. && eased > 0. && eased < 1. && !done);
        assert_eq!(
            motion.sample(start + Duration::from_millis(400)),
            (117., 1., true)
        );
        // A slot keeps its previous offset at the start and settles at rest.
        let step = BUTTON + GAP;
        assert_eq!(slot_slide(2. * step, step, 0.), step);
        assert_eq!(slot_slide(2. * step, step, 1.), 0.);
        assert_eq!(slot_slide(step, step, 0.5), 0.);
        assert_eq!(motion_ease(0.), 0.);
        assert_eq!(motion_ease(1.), 1.);
        assert!(motion_ease(0.5) > 0.5);
    }

    #[test]
    fn held_strip_never_exceeds_the_drawable_work_area() {
        assert_eq!(clamped_width(209., 1280.), 209.);
        assert_eq!(clamped_width(2_000., 1280.), MAX_WIDTH);
        assert_eq!(clamped_width(209., 200.), 188.);
        assert_eq!(clamped_width(209., 8.), 1.);
    }

    #[test]
    fn native_dock_strip_width_and_bottom_margin_are_dpi_independent() {
        assert_eq!(size(1, 0, 1280., 720.), (107., 48.));
        assert_eq!(size(3, 0, 1280., 720.), (191., 48.));
        for scale in [1., 1.25, 1.5] {
            let (w, h) = size(3, 0, 1920. / scale, 1080. / scale);
            assert_eq!((w * scale, h * scale), (191. * scale, 48. * scale));
        }
    }
    #[test]
    fn chooser_never_repositions_the_physical_strip_on_fractional_displays() {
        for scale in [1., 1.25, 1.5] {
            for work_width in [601, 800, 1919, 1920] {
                for groups in [0, 1, 2, 3, 4, 6, 100] {
                    for rows in [1, 8, 100] {
                        let left = -1919;
                        let work_dip = work_width as f32 / scale;
                        let strip = (size(groups, 0, work_dip, 600.).0 * scale).round() as i32;
                        let wide = (size(groups, rows, work_dip, 600.).0 * scale).round() as i32;
                        let raw = dock_left_px(left, work_width, wide, strip);
                        let anchor = dock_left_px(left, work_width, strip, strip);
                        assert_eq!(raw + strip_offset_px(wide, strip), anchor);
                        assert!(raw >= left && raw + wide <= left + work_width);
                    }
                }
            }
        }
    }

    #[test]
    fn native_dock_bounds_many_groups_and_chooser_to_current_work_area() {
        assert_eq!(size(100, 0, 900., 600.), (888., 48.));
        assert_eq!(size(2, 100, 800., 400.), (164., 248.));
        assert_eq!(size(0, 0, 1280., 720.), (163., 48.));
    }
    #[test]
    fn fixed_library_survives_horizontal_overflow_and_picker_has_room() {
        assert_eq!(strip_width(2) - strip_width(1), BUTTON + GAP);
        assert_eq!(size(100, 0, 1280. / 1.5, 720. / 1.5).0, 1280. / 1.5 - 12.);
        let (w, h) = size(3, 1, 800., 600.);
        assert_eq!(w, 191.);
        assert_eq!(h - STRIP, HEADER + ROW + PICKER_PADDING + 2.);
        assert_eq!(menu_width(), 164.);
        assert_eq!(size(2, 1, 800., 600.).0, 164.);
        assert_eq!(size(1, 1, 800., 600.).0, 164.);
        assert_eq!(size(4, 1, 800., 600.).0, 233.);
    }

    #[test]
    fn menu_width_is_fixed_and_centered_for_wider_and_narrower_strips() {
        assert_eq!(menu_width(), 164.);
        for groups in [1usize, 3, 5] {
            let (w, _) = size(groups, 1, 1280., 720.);
            let (sw, _) = size(groups, 0, 1280., 720.);
            let strip_center = strip_offset_px(w as i32, sw as i32) as f32 + sw * 0.5;
            assert!((strip_center - w * 0.5).abs() <= 0.5);
        }
    }
    #[test]
    fn delayed_hover_cannot_resize_a_replaced_or_clicked_dock() {
        let ready = |epoch, explicit, pending, count|
            hover_ready(7, epoch, explicit, pending, "editor", count);
        assert!(ready(7, false, Some("editor"), 2));
        assert!(!ready(7, false, None, 2));
        assert!(!ready(7, false, Some("browser"), 2));
        assert!(!ready(8, false, Some("editor"), 2));
        assert!(!ready(7, true, Some("editor"), 2));
        assert!(!ready(7, false, Some("editor"), 1));
    }

    #[test]
    fn outside_down_does_not_dismiss_newer_picker_or_empty_state() {
        assert!(!picker_should_dismiss(0, 8));
        assert!(picker_should_dismiss(8, 8));
        assert!(!picker_should_dismiss(9, 8));
    }

    #[test]
    fn picker_exit_waits_for_continuous_outside_time() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut exit = PickerExit::default();
        assert!(!exit.expired(at(0), false));
        assert!(!exit.expired(at(249), false));
        assert!(!exit.expired(at(250), true));
        assert!(!exit.expired(at(400), false));
        assert!(!exit.expired(at(649), false));
        assert!(exit.expired(at(650), false));
        assert!(!exit.expired(at(700), true));
    }

    #[test]
    fn native_dock_release_cannot_cross_target_button_or_presentation() {
        let mut p = Press::default();
        p.start(1, 0, 10);
        assert!(!p.finish(2, 0, &10));
        p.start(2, 0, 10);
        assert!(!p.finish(2, 0, &11));
        p.start(2, 1, 11);
        assert!(!p.finish(2, 0, &11));
        p.start(2, 0, 11);
        assert!(p.finish(2, 0, &11));
        assert!(!p.finish(2, 0, &11));
    }
}
impl<T: PartialEq> Press<T> {
    pub(super) fn cancel_if(&mut self, epoch: u32, button: u8, target: &T) {
        if self
            .0
            .as_ref()
            .is_some_and(|(e, b, t)| (*e, *b, t) == (epoch, button, target))
        {
            self.0 = None;
        }
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    #[test]
    fn release_outside_cancels_only_the_exact_control() {
        let mut p = Press::default();
        p.start(3, 0, 12);
        p.cancel_if(3, 0, &13);
        assert!(p.finish(3, 0, &12));
        p.start(4, 1, 15);
        p.cancel_if(4, 1, &15);
        assert!(!p.finish(4, 1, &15));
    }
}

/// The coordinator can authorize first paint or a queued fallback only
/// while the same dock still owns the surface. A launcher request is
/// authoritative even before its own first frame.
pub(crate) fn current_turn(
    current: Option<u32>,
    event: u32,
    dock_on: bool,
    launcher_active: bool,
    launcher_hidden: bool,
) -> bool {
    event != 0 && current == Some(event) && dock_on && !launcher_active && launcher_hidden
}
pub(super) fn may_ack(
    epoch: u32,
    desired: u32,
    placed: u32,
    has_snapshot: bool,
    viewport_matches: impl FnOnce() -> bool,
) -> bool {
    epoch != 0 && desired == epoch && placed == epoch && has_snapshot && viewport_matches()
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HitArea {
    pub width: i32,
    pub height: i32,
    pub strip_width: i32,
    pub strip_height: i32,
    pub menu_width: i32,
    pub menu_height: i32,
    pub radius: i32,
    pub pill_width: i32,
    pub pill_gap: i32,
    /// Quick panel height in px; 0 when closed. Mutually exclusive with the
    /// app menu (`menu_height`), which keeps the centered union shape.
    pub quick_h: i32,
}

impl HitArea {
    /// Reserve space for the status pill before centering the app row.
    /// A wide Alt+Tab preview can borrow that space on a narrow monitor.
    pub fn lane_width(self) -> i32 {
        let lane = self.width - self.pill_gap - self.pill_width;
        if self.menu_height > 0 && self.quick_h == 0 {
            lane.max(self.menu_width)
        } else {
            lane
        }
    }

    pub fn strip_left(self) -> i32 {
        let rest = strip_offset_px(self.lane_width(), self.strip_width);
        if self.quick_h > 0 {
            rest.min(self.width - self.menu_width - self.pill_gap - self.strip_width)
        } else {
            rest
        }
    }

    pub fn pill_left(self) -> i32 {
        self.strip_left() + self.strip_width + self.pill_gap
    }

    /// One physical-pixel sample for the native clip, GPUI, shadow and lens.
    /// Keep the pill anchored until its right edge meets the work area.
    /// Then slide the group left and finally scroll the running apps.
    pub fn sampled(mut self, strip: i32, progress: f32, scale: f32) -> Self {
        self.strip_width = strip.clamp(1, self.strip_width);
        if self.quick_h > 0 {
            let mix = |a: i32, b: i32| a + ((b - a) as f32 * progress.clamp(0., 1.)).round() as i32;
            self.menu_width = mix(self.pill_width, self.menu_width);
            self.quick_h = mix(self.strip_height, self.quick_h);
            self.menu_height = self.quick_h;
            self.strip_width = self.strip_width.min(self.width - self.pill_gap - self.menu_width);
        } else {
            self.menu_height = self.drawn_menu_height(progress, scale);
        }
        self
    }

    /// The status surface always shares the strip baseline.
    pub fn panel_rect(self) -> (i32, i32, i32, i32) {
        let (w, h) = if self.quick_h > 0 {
            (self.menu_width, self.quick_h)
        } else {
            (self.pill_width, self.strip_height)
        };
        (self.pill_left(), self.height - h, w, h)
    }
}
impl HitArea {
    pub fn drawn_menu_height(self, progress: f32, scale: f32) -> i32 {
        let travel = (12. * scale).min(self.menu_height as f32 * 0.15);
        self.menu_height - (travel * (1. - progress.clamp(0., 1.))).round() as i32
    }

    pub fn top(self) -> i32 {
        if self.quick_h > 0 {
            self.height - self.quick_h
        } else {
            self.height - self.strip_height - self.menu_height
        }
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let px = x as f32 + 0.5;
        let py = y as f32 + 0.5;
        if self.menu_height > 0 && self.quick_h == 0 {
            crate::overlay::dock_shape::union_sdf(
                px,
                py - self.top() as f32,
                self.lane_width() as f32,
                (self.height - self.top()) as f32,
                self.radius as f32,
                self.menu_width as f32,
                self.strip_width as f32,
                self.strip_height as f32,
            ) <= 0.0
        } else {
            let strip_top = (self.height - self.strip_height) as f32;
            let in_strip = crate::overlay::dock_shape::rounded_contains(
                px - self.strip_left() as f32,
                py - strip_top,
                self.strip_width as f32,
                self.strip_height as f32,
                self.radius as f32,
            );
            let (panel_l, panel_t, panel_w, panel_h) = self.panel_rect();
            let in_panel = panel_w > 0
                && crate::overlay::dock_shape::rounded_contains(
                    px - panel_l as f32,
                    py - panel_t as f32,
                    panel_w as f32,
                    panel_h as f32,
                    self.radius as f32,
                );
            in_strip || in_panel
        }
    }
}
#[cfg(test)]
mod handoff_tests {
    use super::*;
    #[test]
    fn superseded_paint_and_fallback_cannot_resurrect_a_dock() {
        assert!(current_turn(Some(2), 2, true, false, true));
        for (c, e, d, l, h) in [
            (None, 2, true, false, true),
            (Some(3), 2, true, false, true),
            (Some(2), 2, false, false, true),
            (Some(2), 2, true, true, true),
            (Some(2), 2, true, false, false),
            (Some(0), 0, true, false, true),
        ] {
            assert!(!current_turn(c, e, d, l, h));
        }
    }
    #[test]
    fn no_ack_for_unplaced_wrong_sized_or_unpublished_frame() {
        assert!(may_ack(2, 2, 2, true, || true));
        assert!(!may_ack(2, 2, 2, true, || false));
        for (e, want, placed, model) in [
            (0, 0, 0, true),
            (2, 3, 2, true),
            (2, 2, 1, true),
            (2, 2, 2, false),
        ] {
            assert!(!may_ack(e, want, placed, model, || panic!(
                "superseded frame must not query platform"
            )));
        }
    }
    #[test]
    fn gpui_dock_envelope_only_intercepts_visible_rows() {
        let strip = HitArea {
            width: 163, height: 266, strip_width: 117, strip_height: 56,
            menu_width: 163, menu_height: 0, radius: 16,
            pill_width: 0, pill_gap: 0, quick_h: 0,
        };
        let picker = HitArea { menu_height: 82, ..strip };
        let menu = HitArea { menu_height: 146, ..strip };
        for area in [strip, picker, menu] {
            assert!(area.contains(81, 232));
            assert!(!area.contains(4, 232));
            assert!(!area.contains(81, area.top() - 1));
            assert!(area.contains(81, area.top()));
        }
        for area in [strip, picker, menu] {
            let mut previous = 0;
            for step in 0..=16 {
                let drawn = area.drawn_menu_height(step as f32 / 16., 1.);
                assert!((previous..=area.menu_height).contains(&drawn));
                assert!(area.menu_height - drawn <= 12);
                previous = drawn;
            }
            assert_eq!(previous, area.menu_height);
        }
        assert_eq!(menu.drawn_menu_height(0., 1.), 134);
        assert!(!strip.contains(81, 170));
        assert!(picker.contains(81, 170));
        assert!(!picker.contains(81, 92));
        assert!(menu.contains(81, 92));
    }

    #[test]
    fn tall_menu_keeps_the_pointer_only_over_its_visible_width() {
        let hit = HitArea {
            width: 301, height: 300, strip_width: 301, strip_height: 56,
            menu_width: 163, menu_height: 244, radius: 16,
            pill_width: 0, pill_gap: 0, quick_h: 0,
        };
        assert!(!hit.contains(30, 80));
        assert!(hit.contains(150, 80));
        assert!(!hit.contains(270, 80));
        assert!(hit.contains(30, 270));
    }

    #[test]
    fn widened_chooser_never_intercepts_unpainted_dock_margins_or_corners() {
        let hit = HitArea {
            width: 200,
            height: 130,
            strip_width: 62,
            strip_height: 60,
            menu_width: 120,
            menu_height: 70,
            radius: 8,
            pill_width: 0, pill_gap: 0, quick_h: 0,
        };
        assert!(!hit.contains(6, 48));
        assert!(hit.contains(50, 48));
        assert!(hit.contains(100, 48));
        assert!(hit.contains(100, 100));
        assert!(!hit.contains(6, 100));
        assert!(hit.contains(69, 55));
        assert!(!hit.contains(6, 55));
        assert!(!hit.contains(0, 0));
        assert!(hit.contains(100, 61));
        assert!(hit.contains(100, 69));
        assert!(!hit.contains(200, 59));
    }

    #[test]
    fn pill_and_panel_are_separate_islands_from_the_strip() {
        // Both islands together are centered. The panel opens at the pill's
        // left edge, retaining the gap and sharing the bottom edge.
        let hit = HitArea {
            width: 1149, height: 560, strip_width: 209, strip_height: 56,
            menu_width: 384, menu_height: 300, radius: 16,
            pill_width: 148, pill_gap: 8, quick_h: 300,
        };
        assert_eq!(hit.pill_left(), 609);
        assert_eq!(hit.panel_rect(), (609, 260, 384, 300));
        assert!(hit.contains(496, 530)); // strip
        assert!(hit.contains(680, 530)); // pill / panel bottom
        assert!(!hit.contains(605, 530)); // the gap between strip and pill
        assert!(hit.contains(680, 300)); // panel
        assert!(hit.contains(620, 300)); // panel left edge at the pill edge
        assert!(!hit.contains(600, 300)); // left of the panel, over the gap
        assert!(hit.contains(980, 300)); // panel extends rightwards
        assert!(!hit.contains(680, 250)); // above the panel
        let closed = HitArea { quick_h: 0, menu_height: 0, ..hit };
        assert!(!closed.contains(680, 300));
        assert!(closed.contains(680, 530));
    }
}

pub(super) fn label_bounds(center: i32, top: i32, text: i32, scale: f32, left: i32, right: i32, work_top: i32) -> Option<(i32,i32,i32,i32)> {
    let dip = |v: f32| (v * scale).round() as i32;
    let gap = dip(PICKER_GAP);
    let width = (text + dip(22.)).max(dip(40.)).min(dip(232.)).min(right-left-2*gap);
    let height = dip(28.);
    let y = top-gap-height;
    if width < dip(40.) || height <= 0 || y < work_top { return None; }
    Some(((center-width/2).clamp(left+gap, right-width-gap), y, width, height))
}

#[test]
fn gpui_dock_label_clears_strip_and_stays_on_negative_monitor() {
    for scale in [1.,1.25,1.5] {
        for center in [-1919,-960,-1] {
            let (x,y,w,h) = label_bounds(center,900,720,scale,-1920,0,0).unwrap();
            assert!(x >= -1920 && x+w <= 0);
            assert_eq!(900-y-h, (8.*scale) as i32);
            if center == -960 { assert_eq!(x+w/2, center); }
        }
        assert!(label_bounds(12,20,120,scale,0,25,0).is_none());
    }
}
