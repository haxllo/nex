//! Shell policy shared by the current host and later native bar/dock views.
//! Actual shell reservations and window visibility stay with their HWND owners.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ShellMode {
    Legacy,
    /// Explicit replacement, separate from the safe comparison preview.
    ReplaceDock,
    KeepTaskbar { dock_preview: bool },
}

impl ShellMode {
    #[cfg(target_os = "windows")]
    pub(crate) fn detect() -> Self {
        let preview = std::env::var("NEX_APPBAR_DOCK_PREVIEW").ok();
        // A GPUI AppBar can now run without the GPUI launcher. Its heartbeat
        // must never satisfy the legacy (unleased) Explorer takeover gate.
        // An explicit, recovery-verified WebView dock remains independent.
        let native = cfg!(feature = "gpui-panel");
        let page_free = super::bar::page_free_flag();
        if page_free && !native {
            crate::logging::warn("[nex][bar] NEX_GPUI_NATIVE_BAR requires a GPUI build; retaining the normal bar and Windows taskbar");
        }
        if page_free && preview.as_deref() == Some("replace") {
            crate::logging::warn("[nex][bar] conflicting old preview flags; keeping Explorer taskbar and Nex tray");
        }
        Self::from_preview(native, page_free, preview.as_deref())
    }

    fn from_preview(native: bool, page_free: bool, preview: Option<&str>) -> Self {
        if preview == Some("replace") && !page_free {
            return Self::ReplaceDock;
        }
        Self::from_flags(native || page_free, matches!(preview, Some("1" | "true")))
    }

    fn from_flags(native_requested: bool, dock_preview: bool) -> Self {
        // Latch the requested mode for the run. Losing the GPUI renderer must
        // not unexpectedly let a saved taskbar-replacement setting take over.
        if native_requested || dock_preview {
            Self::KeepTaskbar { dock_preview }
        } else {
            Self::Legacy
        }
    }

    pub(crate) fn replace_taskbar(
        self,
        setting: bool,
        bar_enabled: bool,
        bar_available: bool,
    ) -> bool {
        matches!(self, Self::Legacy) && setting && bar_enabled && bar_available
    }

    pub(crate) fn dock_replacement(self) -> bool {
        matches!(self, Self::ReplaceDock)
    }

    pub(crate) fn keep_tray(self) -> bool {
        !matches!(self, Self::Legacy)
    }

    pub(crate) fn dock_enabled(self, replacement: bool, bar_shown: bool) -> bool {
        match self {
            Self::ReplaceDock => true,
            Self::KeepTaskbar { dock_preview } => dock_preview,
            Self::Legacy => replacement && bar_shown,
        }
    }
}

/// A shown chooser can extend above the fixed bottom-edge keep zone. A
/// previous (hidden, cloaked or off-desktop) rectangle can never reveal it.
pub(crate) fn over_shown_dock(
    revealed: bool,
    visible_bounds: impl FnOnce() -> Option<[i32; 4]>,
    (x, y): (i32, i32),
) -> bool {
    revealed && visible_bounds().is_some_and(|[left, top, right, bottom]| {
        left <= x && x < right && top <= y && y < bottom
    })
}

const HIDE_DWELL: Duration = Duration::from_millis(250);

/// A failed host enqueue must not be treated as a delivered mode change.
pub(crate) fn send_dock_mode(
    last_sent: &mut Option<bool>,
    wanted: bool,
    send: impl FnOnce(bool) -> bool,
) -> bool {
    if *last_sent != Some(wanted) && send(wanted) {
        *last_sent = Some(wanted);
        true
    } else {
        false
    }
}

/// Bound WebView startup retries and invalidate stale retries after a new mode.
#[derive(Default)]
pub(crate) struct DockBuildRetry {
    generation: u64,
    attempts: usize,
}

impl DockBuildRetry {
    pub(crate) fn accept(&mut self, generation: Option<u64>) -> bool {
        if let Some(generation) = generation {
            return generation == self.generation;
        }
        self.generation = self.generation.wrapping_add(1);
        self.attempts = 0;
        true
    }

    pub(crate) fn retry(&mut self) -> Option<(u64, Duration)> {
        const BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];
        let delay = *BACKOFF.get(self.attempts)?;
        self.attempts += 1;
        Some((self.generation, delay))
    }
}

/// A presentation is one continuous turn owning the resting window. A renderer
/// reply describes *that turn*, not merely the dock being enabled. The current
/// target snapshot can legitimately stay the same across multiple such turns.
#[derive(Default)]
pub(crate) struct DockPresentation {
    generation: u32,
    active: bool,
    painted: bool,
    needs_sync_measure: bool,
    pub(crate) recovery_button: bool,
}

impl DockPresentation {
    pub(crate) fn begin(&mut self) -> u32 {
        // Keep the wire epoch exactly representable by JS. A queued IPC or
        // 400ms timer cannot survive 2^32 distinct native handoffs.
        self.generation = self.generation.wrapping_add(1).max(1);
        self.active = true;
        self.painted = false;
        self.needs_sync_measure = false;
        self.generation
    }

    pub(crate) fn end(&mut self) {
        self.active = false;
    }

    pub(crate) fn current(&self) -> Option<u32> {
        self.active.then_some(self.generation)
    }

    pub(crate) fn accept_frame(&mut self, epoch: u32) -> bool {
        if self.current() != Some(epoch) {
            return false;
        }
        self.painted = true;
        true
    }

    pub(crate) fn accepts_input(&self, epoch: u32) -> bool {
        self.painted && self.current() == Some(epoch)
    }

    /// A throttled WebView may not run its animation frame while cloaked.
    /// Request a synchronous measurement; never reveal an unconfirmed page.
    pub(crate) fn timeout(&mut self, epoch: u32) -> bool {
        if self.current() != Some(epoch) || self.painted {
            return false;
        }
        self.needs_sync_measure = true;
        true
    }

    pub(crate) fn needs_sync_measure(&self) -> bool {
        self.needs_sync_measure && !self.painted
    }
}

/// A painted, hit-testable recovery button must renew its lease. A new turn,
/// disabled button or missing renderer cannot inherit the last turn's proof.
pub(crate) const RECOVERY_TTL: Duration = Duration::from_secs(5);
pub(crate) fn recent_recovery(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|seen| now.saturating_duration_since(seen) < RECOVERY_TTL)
}

impl DockPresentation {
    pub(crate) fn accepts_recovery(&self, epoch: u32, hit_testable: bool) -> bool {
        self.recovery_button && hit_testable && self.accepts_input(epoch)
    }
}

/// Pointer-driven dock reveal independent of any renderer. While the launcher
/// owns the foreground, keep the previous return decision and discard old dwell.
#[derive(Default)]
pub(crate) struct DockPeek {
    revealed: bool,
    leave_at: Option<Instant>,
}

impl DockPeek {
    pub(crate) fn update(
        &mut self,
        now: Instant,
        dock_enabled: bool,
        auto_hide: bool,
        launcher_open: bool,
        near_edge: impl FnOnce(bool) -> bool,
    ) -> bool {
        if !dock_enabled {
            *self = Self::default();
        } else if !auto_hide {
            *self = Self {
                revealed: true,
                leave_at: None,
            };
        } else if launcher_open {
            self.leave_at = None;
        } else if near_edge(self.revealed) {
            self.revealed = true;
            self.leave_at = None;
        } else if self.revealed {
            let left = *self.leave_at.get_or_insert(now);
            if now.saturating_duration_since(left) >= HIDE_DWELL {
                *self = Self::default();
            }
        }
        self.revealed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_and_tall_visible_docks_keep_the_pointer_without_inflating_the_reveal_zone() {
        let short = [-650, 700, -450, 760];
        let tall = [-650, 390, -450, 760];
        assert!(over_shown_dock(true, || Some(short), (-550, 730)));
        assert!(over_shown_dock(true, || Some(tall), (-550, 421)));
        assert!(!over_shown_dock(true, || Some(short), (-550, 421)));
        assert!(!over_shown_dock(true, || Some(tall), (-450, 421)));
        assert!(!over_shown_dock(true, || Some(tall), (-550, 760)));
        assert!(!over_shown_dock(true, || None, (-550, 421))); // cloaked / missing HWND
        assert!(!over_shown_dock(false, || panic!("hidden bounds must not be read"), (-550, 421)));
    }

    #[test]
    fn stale_frames_timers_and_input_cannot_cross_a_dock_launcher_dock_roundtrip() {
        let mut d = DockPresentation::default();
        let a = d.begin();
        assert!(!d.accepts_input(a));
        assert!(d.accept_frame(a));
        assert!(d.accepts_input(a));
        d.end();
        assert!(!d.accept_frame(a));
        assert!(!d.accepts_input(a));
        let b = d.begin();
        assert_ne!(a, b);
        assert!(!d.timeout(a));
        assert!(!d.accept_frame(a));
        assert!(!d.accepts_input(a));
        assert!(!d.accepts_input(b));
        assert!(d.accept_frame(b));
        assert!(d.accepts_input(b));
        assert!(!d.timeout(b));
    }

    #[test]
    fn a_slow_page_rechecks_the_current_layout_but_never_grants_input_on_timeout() {
        let mut d = DockPresentation::default();
        let a = d.begin();
        assert!(d.timeout(a));
        assert!(d.needs_sync_measure());
        assert!(!d.accepts_input(a));
        assert!(d.accept_frame(a));
        assert!(!d.needs_sync_measure());
        let b = d.begin(); // a fresh show, even before the old page could hide
        assert!(!d.needs_sync_measure());
        assert!(!d.accepts_input(b));
        d.end(); // fullscreen, disable or launcher takes over
        assert!(!d.timeout(b));
        assert_eq!(d.current(), None);
    }

    #[test]
    fn takeover_requires_current_paint_hit_testing_and_a_fresh_recovery_control() {
        let mut d = DockPresentation::default();
        d.recovery_button = true;
        let epoch = d.begin();
        assert!(!d.accepts_recovery(epoch, true));
        assert!(d.accept_frame(epoch));
        assert!(!d.accepts_recovery(epoch, false));
        assert!(d.accepts_recovery(epoch, true));
        let t = Instant::now();
        assert!(!recent_recovery(None, t));
        assert!(recent_recovery(Some(t), t));
        assert!(!recent_recovery(Some(t), t + RECOVERY_TTL));
        d.end();
        assert!(!d.accepts_recovery(epoch, true));
        let next = d.begin();
        assert!(!d.accept_frame(epoch));
        assert!(d.accept_frame(next));
        d.recovery_button = false;
        assert!(!d.accepts_recovery(next, true));
    }

    #[test]
    fn gpui_default_bar_never_authorizes_explorer_changes_or_selects_a_dock() {
        let default = ShellMode::from_preview(true, false, None);
        let comparison = ShellMode::from_preview(true, false, Some("1"));
        let replacement = ShellMode::from_preview(true, false, Some("replace"));
        for enabled in [true, false] {
            for healthy in [true, false] {
                for saved in [true, false] {
                    for mode in [default, comparison, replacement] {
                        assert!(mode.keep_tray());
                        assert!(!mode.replace_taskbar(saved, enabled, healthy));
                    }
                }
                assert!(!default.dock_enabled(false, healthy));
                assert!(comparison.dock_enabled(false, healthy));
                assert!(replacement.dock_enabled(false, healthy));
            }
        }
        assert!(!default.dock_replacement() && !comparison.dock_replacement());
        assert!(replacement.dock_replacement());
    }

    #[test]
    fn gpui_page_free_host_never_takes_the_taskbar_even_with_conflicting_replace() {
        for preview in [None, Some("replace"), Some("1"), Some("true")] {
            let mode = ShellMode::from_preview(true, true, preview);
            let unsupported = ShellMode::from_preview(false, true, preview);
            assert!(!unsupported.dock_replacement() && !unsupported.replace_taskbar(true, true, true));
            assert!(!mode.dock_replacement() && mode.keep_tray());
            for active in [false, true] {
                assert!(!mode.replace_taskbar(true, true, active));
                assert_eq!(mode.dock_enabled(false, active), matches!(preview, Some("1" | "true")));
            }
        }
        assert!(ShellMode::from_preview(true, false, Some("replace")).dock_replacement());
    }

    #[test]
    fn replacement_does_not_depend_on_a_bar_or_hide_explorer_on_startup() {
        let mode = ShellMode::ReplaceDock;
        assert!(mode.dock_replacement());
        assert!(mode.keep_tray());
        assert!(mode.dock_enabled(false, false));
        assert!(!mode.replace_taskbar(true, true, true)); // legacy startup gate
        assert!(!ShellMode::from_flags(true, true).dock_replacement());
    }

    #[test]
    fn native_and_preview_modes_never_replace_the_taskbar() {
        for (native, preview) in [(true, false), (true, true), (false, true)] {
            let mode = ShellMode::from_flags(native, preview);
            assert!(mode.keep_tray());
            for available in [false, true] {
                assert!(!mode.replace_taskbar(true, true, available));
            }
            for shown in [false, true] {
                assert_eq!(mode.dock_enabled(false, shown), preview);
            }
        }
    }

    #[test]
    fn legacy_gate_preserves_fullscreen_behavior_but_never_leans_on_a_failed_bar() {
        let mode = ShellMode::from_flags(false, false);
        assert!(!mode.keep_tray());
        assert!(!mode.replace_taskbar(false, true, true));
        assert!(!mode.replace_taskbar(true, false, true));
        assert!(!mode.replace_taskbar(true, true, false));
        let active = mode.replace_taskbar(true, true, true);
        assert!(active);
        assert!(mode.dock_enabled(active, true));
        assert!(!mode.dock_enabled(active, false)); // legacy bar must be shown
        assert!(!mode.dock_enabled(false, true)); // merely showing a bar doesn't enable the dock
    }

    #[test]
    fn dock_preview_alone_reveals_without_bar_and_yields_to_fullscreen() {
        let mode = ShellMode::from_flags(true, true);
        let mut peek = DockPeek::default();
        // A disabled, starting or failed AppBar must not strand the dock.
        let enabled = mode.dock_enabled(false, false);
        let t = Instant::now();
        assert!(peek.update(t, enabled, false, false, |_| unreachable!()));
        let fullscreen = true;
        assert!(!peek.update(t, enabled && !fullscreen, false, false, |_| unreachable!()));
    }

    #[test]
    fn opening_and_dismissing_launcher_preserves_the_dock_return_state() {
        let t = Instant::now();
        let mut dock = DockPeek::default();
        assert!(dock.update(t, true, true, false, |already| !already));
        assert!(dock.update(t, true, true, true, |_| panic!("launcher owns focus")));
        assert!(dock.update(t + HIDE_DWELL, true, true, false, |_| false));
        assert!(!dock.update(t + 2 * HIDE_DWELL, true, true, false, |_| false));
    }

    #[test]
    fn fullscreen_or_disable_clears_dwell_and_peek_immediately() {
        let t = Instant::now();
        let mut dock = DockPeek::default();
        assert!(dock.update(t, true, false, false, |_| panic!("no autoclose")));
        assert!(!dock.update(t, false, true, true, |_| panic!("dock disabled")));
        assert!(!dock.update(t, true, true, false, |_| false));
    }

    #[test]
    fn dock_mode_is_only_committed_after_the_host_accepts_delivery() {
        let mut last = None;
        assert!(!send_dock_mode(&mut last, true, |_| false));
        assert_eq!(last, None);
        assert!(send_dock_mode(&mut last, true, |on| on));
        assert!(!send_dock_mode(&mut last, true, |_| unreachable!()));
        assert!(send_dock_mode(&mut last, false, |on| !on));
        assert_eq!(last, Some(false));
    }

    #[test]
    fn dock_build_retry_is_bounded_and_a_mode_change_cancels_old_retries() {
        let mut retry = DockBuildRetry::default();
        assert!(retry.accept(None));
        let (generation, first) = retry.retry().unwrap();
        assert!(retry.accept(Some(generation)));
        let (same, second) = retry.retry().unwrap();
        assert_eq!(same, generation);
        assert!(second > first);
        assert!(retry.retry().is_none());
        assert!(retry.accept(None)); // disabled or a new requested reveal
        assert!(!retry.accept(Some(generation)));
        assert_eq!(retry.retry().unwrap().1, first);
    }

    #[test]
    fn reentering_the_keep_zone_restarts_the_dwell() {
        let t = Instant::now();
        let mut dock = DockPeek::default();
        assert!(dock.update(t, true, true, false, |_| true));
        assert!(dock.update(t, true, true, false, |_| false));
        assert!(dock.update(t + HIDE_DWELL / 2, true, true, false, |shown| shown));
        assert!(dock.update(t + HIDE_DWELL, true, true, false, |_| false));
    }
}
