//! The WebView dock occupies 60 DIP: 10 DIP inline padding and a 1 DIP
//! border on each side, 40 DIP buttons, and 3 DIP gaps. A chooser extends
//! upward from the same running-app strip; it never pushes the strip down.
pub(super) const STRIP: f32 = 60.;
pub(super) const BUTTON: f32 = 40.;
pub(super) const GAP: f32 = 3.;
pub(super) const ART: f32 = 26.;
pub(super) const ROW: f32 = 23.;
pub(super) const HEADER: f32 = 21.;

/// A cheap foreground observation, independent of a running-window scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WindowOwner(pub isize, pub u32, pub u32);

pub(super) fn is_foreground(foreground: Option<WindowOwner>, target: WindowOwner) -> bool {
    foreground == Some(target)
}

pub(super) fn size(groups: usize, rows: usize, work_w: f32, work_h: f32) -> (f32, f32) {
    let strip = if groups == 0 {
        120.
    } else {
        22. + BUTTON * groups as f32 + GAP * groups.saturating_sub(1) as f32
    };
    let width = if rows == 0 { strip } else { strip.max(200.) };
    let popup = if rows == 0 {
        0.
    } else {
        (HEADER + ROW * rows as f32 + 8.)
            .min((work_h - STRIP - 12.).max(0.))
            .min(work_h / 2.)
    };
    (
        width.min(1200.).min((work_w - 12.).max(1.)),
        (STRIP + popup).min((work_h - 6.).max(1.)),
    )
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
    fn native_dock_strip_width_and_bottom_margin_are_dpi_independent() {
        assert_eq!(size(1, 0, 1280., 720.), (62., 60.));
        assert_eq!(size(3, 0, 1280., 720.), (148., 60.));
        for scale in [1., 1.25, 1.5] {
            let (w, h) = size(3, 0, 1920. / scale, 1080. / scale);
            assert_eq!((w * scale, h * scale), (148. * scale, 60. * scale));
        }
    }
    #[test]
    fn native_dock_bounds_many_groups_and_chooser_to_current_work_area() {
        assert_eq!(size(100, 0, 900., 600.), (888., 60.));
        assert_eq!(size(2, 100, 800., 400.), (200., 260.));
        assert_eq!(size(0, 0, 1280., 720.), (120., 60.));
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

/// `replace` is owned solely by the verified WebView recovery renderer.
pub(super) fn opt_in(native_launcher: bool, dock: Option<&str>, shell: Option<&str>) -> bool {
    native_launcher && dock == Some("1") && matches!(shell, Some("1" | "true"))
}
#[cfg(test)]
mod opt_in_tests {
    use super::*;
    #[test]
    fn default_legacy_and_replacement_never_use_the_native_dock() {
        for mode in [None, Some("0"), Some("replace"), Some("anything")] {
            assert!(!opt_in(true, Some("1"), mode));
        }
        assert!(!opt_in(false, Some("1"), Some("1")));
        assert!(!opt_in(true, None, Some("1")));
        assert!(opt_in(true, Some("1"), Some("true")));
    }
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
    pub radius: i32,
}
impl HitArea {
    pub fn contains(self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let strip_top = (self.height - self.strip_height).max(0);
        let (left, top, w, h) = if y >= strip_top {
            (
                (self.width - self.strip_width) / 2,
                strip_top,
                self.strip_width,
                self.height - strip_top,
            )
        } else {
            (0, 0, self.width, strip_top)
        };
        let (x, y) = (x - left, y - top);
        if x < 0 || y < 0 || x >= w || y >= h {
            return false;
        }
        let r = self.radius.min(w / 2).min(h / 2);
        let dx = (r - x).max(x - (w - 1 - r)).max(0);
        let dy = (r - y).max(y - (h - 1 - r)).max(0);
        dx * dx + dy * dy <= r * r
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
    fn widened_chooser_never_intercepts_unpainted_dock_margins_or_corners() {
        let hit = HitArea {
            width: 200,
            height: 130,
            strip_width: 62,
            strip_height: 60,
            radius: 8,
        };
        assert!(hit.contains(6, 48));
        assert!(hit.contains(100, 100));
        assert!(!hit.contains(6, 100));
        assert!(!hit.contains(69, 70));
        assert!(!hit.contains(0, 0));
        assert!(!hit.contains(200, 59));
    }
}
