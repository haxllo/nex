//! Shell policy shared by the current host and later native bar/dock views.
//! Actual shell reservations and window visibility stay with their HWND owners.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ShellMode {
    Legacy,
    KeepTaskbar { dock_preview: bool },
}

impl ShellMode {
    #[cfg(target_os = "windows")]
    pub(crate) fn detect() -> Self {
        let dock_preview = matches!(
            std::env::var("NEX_APPBAR_DOCK_PREVIEW").as_deref(),
            Ok("1" | "true")
        );
        #[cfg(feature = "gpui-panel")]
        let native_requested = super::gpui_host::requested_only();
        #[cfg(not(feature = "gpui-panel"))]
        let native_requested = false;
        Self::from_flags(native_requested, dock_preview)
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

    pub(crate) fn keep_tray(self) -> bool {
        matches!(self, Self::KeepTaskbar { .. })
    }

    pub(crate) fn dock_enabled(self, replacement: bool, bar_shown: bool) -> bool {
        match self {
            Self::KeepTaskbar { dock_preview } => dock_preview,
            Self::Legacy => replacement && bar_shown,
        }
    }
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
