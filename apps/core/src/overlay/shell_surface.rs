//! Shell policy shared by the current host and later native bar/dock views.
//! Actual shell reservations and window visibility stay with their HWND owners.

#[path = "shell_surface/recovery.rs"]
pub(crate) mod recovery;
use recovery::{Access, PresentationHealth};
use std::time::{Duration, Instant};

/// The old taskbar gate could be saved but inactive in a GPUI preview
/// or with no top bar. Remember eligibility at launch, not the live AppBar
/// setting: turning AppBar on later must never implicitly opt in to Dock.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShellMode {
    pub(crate) comparison: bool,
    legacy_eligible: bool,
    pub(crate) keep_tray: bool,
}

impl ShellMode {
    #[cfg(target_os = "windows")]
    pub(crate) fn detect(bar_enabled: bool) -> Self {
        let preview = std::env::var("NEX_APPBAR_DOCK_PREVIEW").ok();
        Self::from_startup(
            bar_enabled,
            cfg!(feature = "gpui-panel"),
            std::env::var("NEX_GPUI_NATIVE_BAR").as_deref() == Ok("1"),
            preview.as_deref(),
        )
    }

    pub(crate) fn from_startup(
        bar: bool,
        gpui: bool,
        old_native: bool,
        preview: Option<&str>,
    ) -> Self {
        let comparison = matches!(preview, Some("1" | "true"));
        Self {
            comparison,
            legacy_eligible: !comparison
                && !old_native
                && (preview == Some("replace") || (!gpui && bar)),
            keep_tray: comparison || gpui || old_native || preview == Some("replace"),
        }
    }

    pub(crate) fn requested(self, explicit: Option<bool>, old_gate: bool) -> bool {
        explicit.unwrap_or(old_gate && self.legacy_eligible)
    }

    /// A comparison remains a non-owning renderer, even with a saved opt-in.
    /// A supported layout is checked again by the lease worker on every poll.
    pub(crate) fn plan(
        self,
        enabled: bool,
        worker: bool,
        single_monitor: impl FnOnce() -> bool,
    ) -> DockPlan {
        if self.comparison {
            DockPlan::Compare
        } else if !enabled {
            DockPlan::Off
        } else if !worker {
            DockPlan::Unavailable
        } else if !single_monitor() {
            DockPlan::Unsupported
        } else {
            DockPlan::Replace
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockPlan {
    Off,
    Compare,
    Unsupported,
    Unavailable,
    Replace,
    ReplaceNative,
}

impl DockPlan {
    pub(crate) fn enabled(self) -> bool {
        matches!(self, Self::Compare | Self::Replace | Self::ReplaceNative)
    }
    pub(crate) fn recovery(self) -> bool {
        matches!(self, Self::Replace | Self::ReplaceNative)
    }
}

/// Only the storage and the HWND owners are platform-specific. Use the same
/// transition on a successful Settings save and on regular 250 ms ticks.
pub(crate) trait DockHost {
    fn configure_recovery(&self, on: bool) -> bool;
    fn show(&self, on: bool) -> bool;
    fn fullscreen(&self) -> bool;
    fn launcher_open(&self) -> bool;
    fn settings_opening(&self) -> bool {
        false
    }
    fn near_edge(&self, revealed: bool) -> bool;
    fn recovery_fresh(&self) -> bool;
    fn escape_route(&self) -> Access;
    fn native_owner(&self, _now: Instant) -> Access {
        Access::Lost
    }
    fn native_painted(&self) -> bool {
        false
    }
    fn send_lease(&mut self, on: bool) -> bool;
}

#[derive(Default)]
pub(crate) struct DockSession {
    peek: DockPeek,
    recovery: bool,
    shown: Option<bool>,
    pulse: Option<Instant>,
    health: PresentationHealth,
    plan: Option<DockPlan>,
    keep_edge: bool,
}

impl DockSession {
    pub(crate) fn shown(&self) -> bool {
        self.shown == Some(true)
    }

    /// Whether the bottom work-area reservation should remain in place even
    /// while the Launcher temporarily hides the Dock.
    pub(crate) fn keep_edge(&self) -> bool {
        self.keep_edge
    }

    pub(crate) fn reset_peek(&mut self) {
        self.peek = DockPeek::default();
    }

    pub(crate) fn release(&mut self, host: &mut impl DockHost) {
        if self.pulse.take().is_some() {
            host.send_lease(false);
        }
    }

    pub(crate) fn transition(&mut self) {
        self.health.transition();
    }

    /// Desktop lifetime is independent from presentation lifetime, but a
    /// responsive Restore route is mandatory in every state.
    pub(crate) fn sync(
        &mut self,
        plan: DockPlan,
        auto_hide: bool,
        now: Instant,
        host: &mut impl DockHost,
    ) -> &'static str {
        if self.plan.replace(plan) != Some(plan) {
            self.release(host);
            self.health = PresentationHealth::default();
        }
        if plan.recovery() && !self.recovery {
            self.recovery = host.configure_recovery(true);
        }
        let native = plan == DockPlan::ReplaceNative;
        let owner = if native && self.recovery {
            host.native_owner(now)
        } else {
            Access::Lost
        };
        let route = host.escape_route();
        let active = plan.enabled()
            && (!plan.recovery() || route == Access::Ready)
            && (!native || owner == Access::Ready);
        let fullscreen = active && host.fullscreen();
        // Constructing Settings runs synchronously on the Tao coordinator.
        // Don't start a first-frame deadline that it cannot service.
        let settings_opening = native && host.settings_opening();
        let launcher = host.launcher_open() || settings_opening;
        // A new native lease must prove a real painted, usable dock once.
        // Present it normally on enable even with Auto-hide on; never pop it
        // over Search or a fullscreen app just to acquire the lease.
        let preparing_native = native && self.pulse.is_none() && !launcher;
        let show = self.peek.update(
            now,
            active && !fullscreen && self.recovery == plan.recovery(),
            auto_hide && !preparing_native,
            launcher,
            |revealed| host.near_edge(revealed),
        );
        // With auto-hide off the Dock stays visible even while the Launcher
        // is open; auto-hide keeps its existing launcher-hide behaviour.
        let show = show && !settings_opening && (!native || !launcher || !auto_hide);
        let hidden = settings_opening || (launcher && auto_hide) || fullscreen || (auto_hide && !show);
        // Keep the reserved bottom strip while the Launcher only hides the
        // Dock visually; releasing it would resize maximized windows on every
        // open/close. Fullscreen, auto-hide and disabling still release it.
        self.keep_edge = !auto_hide && active && !fullscreen && (show || launcher);
        let painted = show
            && self.shown()
            && if native { host.native_painted() } else { host.recovery_fresh() };
        let ready = plan.recovery()
            && self.recovery
            && route == Access::Ready
            && (!native
                || (owner == Access::Ready && (!hidden || self.pulse.is_some())))
            && self.health.allows(now, hidden, painted, self.pulse.is_some());
        if !ready {
            self.release(host);
        } else if self
            .pulse
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        {
            if !host.send_lease(true) {
                self.pulse = None;
                send_dock_mode(&mut self.shown, false, |on| host.show(on));
                return "unavailable";
            }
            self.pulse = Some(now);
        }
        send_dock_mode(&mut self.shown, show, |on| host.show(on));
        if self.shown() != show {
            self.release(host);
        }
        if !plan.recovery() && self.recovery && !self.shown() && host.configure_recovery(false) {
            self.recovery = false;
        }
        match plan {
            DockPlan::Off => "off",
            DockPlan::Compare => "comparison",
            DockPlan::Unsupported => "monitors",
            DockPlan::Unavailable => "unavailable",
            _ if !self.recovery || self.shown() != show => "unavailable",
            _ if route == Access::Conflict => "conflict",
            _ if route == Access::Lost => "recoveryLost",
            _ if route == Access::Waiting => "checking",
            DockPlan::ReplaceNative if owner == Access::Lost => "unavailable",
            DockPlan::ReplaceNative if !ready => "waitingNative",
            _ if !ready => "waiting",
            DockPlan::Replace | DockPlan::ReplaceNative => "leased",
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
    revealed
        && visible_bounds().is_some_and(|[left, top, right, bottom]| {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DockRenderer {
    #[default]
    WebView,
    #[cfg(any(feature = "gpui-panel", test))]
    NativeGpui,
}

/// A presentation is one continuous turn owning the resting window. A renderer
/// reply describes *that turn*, not merely the dock being enabled. The current
/// target snapshot can legitimately stay the same across multiple such turns.
#[derive(Default)]
pub(crate) struct DockPresentation {
    generation: u32,
    active: bool,
    renderer: DockRenderer,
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
        self.renderer = DockRenderer::WebView;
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

    pub(crate) fn current_for(&self, renderer: DockRenderer) -> Option<u32> {
        self.current().filter(|_| self.renderer == renderer)
    }

    #[cfg(any(feature = "gpui-panel", test))]
    pub(crate) fn select_native(&mut self, epoch: u32) -> bool {
        if self.current_for(DockRenderer::WebView) != Some(epoch)
            || self.painted
            || self.recovery_button
        {
            return false;
        }
        self.renderer = DockRenderer::NativeGpui;
        true
    }

    pub(crate) fn accept_frame(&mut self, renderer: DockRenderer, epoch: u32) -> bool {
        if self.current_for(renderer) != Some(epoch) {
            return false;
        }
        self.painted = true;
        true
    }

    pub(crate) fn accepts_input(&self, renderer: DockRenderer, epoch: u32) -> bool {
        self.painted && self.current_for(renderer) == Some(epoch)
    }

    /// A throttled WebView may not run its animation frame while cloaked.
    /// Request a synchronous measurement; never reveal an unconfirmed page.
    pub(crate) fn timeout(&mut self, epoch: u32) -> bool {
        if self.current_for(DockRenderer::WebView) != Some(epoch) || self.painted {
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
        self.recovery_button && hit_testable && self.accepts_input(DockRenderer::WebView, epoch)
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

    struct Desktop {
        launcher: bool,
        settings_opening: bool,
        fullscreen: bool,
        edge: bool,
        clickable: bool,
        route: Access,
        owner: Access,
        native_frame: bool,
        changes: Vec<bool>,
    }

    impl Default for Desktop {
        fn default() -> Self {
            Self {
                launcher: false,
                settings_opening: false,
                fullscreen: false,
                edge: false,
                clickable: false,
                route: Access::Ready,
                owner: Access::Lost,
                native_frame: false,
                changes: Vec::new(),
            }
        }
    }

    impl DockHost for Desktop {
        fn configure_recovery(&self, _: bool) -> bool {
            true
        }
        fn show(&self, _: bool) -> bool {
            true
        }
        fn launcher_open(&self) -> bool {
            self.launcher
        }
        fn settings_opening(&self) -> bool {
            self.settings_opening
        }
        fn fullscreen(&self) -> bool {
            self.fullscreen
        }
        fn near_edge(&self, _: bool) -> bool {
            self.edge
        }
        fn recovery_fresh(&self) -> bool {
            self.clickable
        }
        fn escape_route(&self) -> Access {
            self.route
        }
        fn native_owner(&self, _: Instant) -> Access {
            self.owner
        }
        fn native_painted(&self) -> bool {
            self.native_frame
        }
        fn send_lease(&mut self, on: bool) -> bool {
            self.changes.push(on);
            true
        }
    }

    #[test]
    fn auto_hide_launcher_and_fullscreen_never_release_a_healthy_lease() {
        let mut session = DockSession::default();
        let mut host = Desktop::default();
        let t = Instant::now();
        for second in 0..35 {
            let at = t + Duration::from_secs(second);
            // Start auto-hidden. Open the launcher, reveal Dock after
            // dismissal, go fullscreen, then return and hide it again.
            host.launcher = (6..12).contains(&second);
            host.fullscreen = (18..25).contains(&second);
            host.edge = (12..29).contains(&second);
            host.clickable = (14..18).contains(&second) || (27..31).contains(&second);
            assert_eq!(
                session.sync(DockPlan::Replace, true, at, &mut host),
                "leased"
            );
            if host.fullscreen || host.launcher || second < 6 {
                assert!(!session.shown());
            }
        }
        assert_eq!(host.changes, vec![true; 35]);
        // A real Restore must not depend on a visible dock.
        assert!(!session.shown());
        assert_eq!(
            session.sync(DockPlan::Off, true, t + Duration::from_secs(35), &mut host),
            "off"
        );
        assert!(host.changes.ends_with(&[true, false]));
    }

    #[test]
    fn off_or_lost_recovery_releases_even_with_launcher_open() {
        for interrupted in [
            DockPlan::Replace,
            DockPlan::Off,
            DockPlan::Unavailable,
            DockPlan::Unsupported,
        ] {
            let mut session = DockSession::default();
            let mut host = Desktop {
                launcher: true,
                ..Default::default()
            };
            let t = Instant::now();
            assert_eq!(
                session.sync(DockPlan::Replace, true, t, &mut host),
                "leased"
            );
            if interrupted == DockPlan::Replace {
                host.route = Access::Lost;
            }
            session.sync(interrupted, true, t, &mut host);
            assert_eq!(host.changes, [true, false]);
        }
    }

    #[test]
    fn shortcut_is_mandatory_even_if_a_dock_frame_was_verified() {
        let mut session = DockSession::default();
        let mut host = Desktop {
            clickable: true,
            route: Access::Waiting,
            ..Default::default()
        };
        let t = Instant::now();
        for route in [Access::Waiting, Access::Conflict, Access::Lost] {
            host.route = route;
            session.sync(DockPlan::Replace, false, t, &mut host);
            assert!(host.changes.is_empty());
        }
        host.route = Access::Ready;
        session.sync(DockPlan::Replace, false, t, &mut host);
        session.sync(DockPlan::Replace, false, t, &mut host);
        host.route = Access::Conflict;
        session.sync(DockPlan::Replace, false, t, &mut host);
        assert_eq!(host.changes, [true, false]);
    }

    #[test]
    fn fresh_visible_dock_after_launcher_requires_a_new_paint_within_the_deadline() {
        let mut session = DockSession::default();
        let mut host = Desktop::default();
        let t = Instant::now();
        session.sync(DockPlan::Replace, false, t, &mut host);
        host.clickable = true;
        session.sync(DockPlan::Replace, false, t, &mut host);
        host.launcher = true;
        host.clickable = false;
        session.transition();
        session.sync(DockPlan::Replace, false, t, &mut host);
        host.launcher = false;
        session.sync(DockPlan::Replace, false, t, &mut host);
        assert_eq!(host.changes, [true]);
        session.sync(DockPlan::Replace, false, t + RECOVERY_TTL, &mut host);
        assert_eq!(host.changes, [true, false]);
        // Auto-hide after a hung renderer must not reacquire the taskbar.
        session.sync(DockPlan::Replace, true, t + 2 * RECOVERY_TTL, &mut host);
        session.sync(DockPlan::Replace, true, t + 3 * RECOVERY_TTL, &mut host);
        assert_eq!(host.changes, [true, false]);
    }

    #[test]
    fn native_dock_never_starts_its_frame_budget_before_the_desktop_owner_answers() {
        let mut session = DockSession::default();
        let mut host = Desktop {
            owner: Access::Waiting,
            ..Default::default()
        };
        let t = Instant::now();
        let plan = DockPlan::ReplaceNative;
        for now in [t, t + RECOVERY_TTL, t + 2 * RECOVERY_TTL] {
            assert_eq!(session.sync(plan, false, now, &mut host), "waitingNative");
            assert!(!session.shown());
            assert!(host.changes.is_empty());
        }
        host.owner = Access::Ready;
        let ready = t + 3 * RECOVERY_TTL;
        assert_eq!(session.sync(plan, false, ready, &mut host), "waitingNative");
        assert!(session.shown());
        assert!(host.changes.is_empty());
        host.native_frame = true;
        assert_eq!(session.sync(plan, false, ready, &mut host), "leased");
        assert_eq!(host.changes, [true]);
    }

    #[test]
    fn native_cold_auto_hide_cannot_lease_from_conceal_or_webview_proof() {
        let mut session = DockSession::default();
        let mut host = Desktop {
            launcher: true,
            clickable: true,
            owner: Access::Ready,
            ..Default::default()
        };
        let t = Instant::now();
        let plan = DockPlan::ReplaceNative;
        assert_eq!(session.sync(plan, true, t, &mut host), "waitingNative");
        assert!(!session.shown());
        host.launcher = false;
        host.fullscreen = true;
        session.sync(plan, true, t, &mut host);
        assert!(!session.shown());
        host.fullscreen = false;
        session.sync(plan, true, t, &mut host);
        assert!(session.shown()); // Initial presentation, no pointer required.
        session.sync(plan, true, t, &mut host);
        assert!(host.changes.is_empty()); // A WebView frame still proves nothing.
        host.native_frame = true;
        host.owner = Access::Waiting;
        session.sync(plan, true, t, &mut host);
        assert!(host.changes.is_empty()); // GPUI owner must answer too.
        host.owner = Access::Ready;
        host.route = Access::Conflict;
        session.sync(plan, true, t, &mut host);
        assert!(host.changes.is_empty()); // Independent restore must answer.
        host.route = Access::Ready;
        session.sync(plan, true, t, &mut host);
        session.sync(plan, true, t, &mut host);
        assert_eq!(host.changes, [true]);
    }

    #[test]
    fn native_dock_reacquires_only_after_fullscreen_ends_and_a_new_frame_paints() {
        let mut session = DockSession::default();
        let mut host = Desktop { owner: Access::Ready, native_frame: true, ..Default::default() };
        let start = Instant::now();
        let plan = DockPlan::ReplaceNative;
        session.sync(plan, true, start, &mut host);
        assert_eq!(session.sync(plan, true, start, &mut host), "leased");

        host.fullscreen = true;
        host.owner = Access::Lost;
        host.native_frame = false;
        let retry = start + Duration::from_secs(2);
        assert_eq!(session.sync(plan, true, retry, &mut host), "unavailable");
        assert!(!session.shown());
        assert_eq!(host.changes, [true, false]);

        host.owner = Access::Ready;
        session.sync(plan, true, retry, &mut host);
        assert!(!session.shown());
        assert_eq!(host.changes, [true, false]);

        host.fullscreen = false;
        assert_eq!(session.sync(plan, true, retry, &mut host), "waitingNative");
        assert!(session.shown());
        assert_eq!(host.changes, [true, false]);
        host.native_frame = true;
        assert_eq!(session.sync(plan, true, retry, &mut host), "leased");
        assert_eq!(host.changes, [true, false, true]);
    }

    #[test]
    fn native_concealed_lease_renews_only_until_owner_or_restore_is_lost() {
        for (owner, route, next) in [
            (Access::Lost, Access::Ready, DockPlan::ReplaceNative),
            (Access::Ready, Access::Lost, DockPlan::ReplaceNative),
            (Access::Ready, Access::Ready, DockPlan::Off),
            (Access::Ready, Access::Ready, DockPlan::Unsupported),
        ] {
            let mut session = DockSession::default();
            let mut host = Desktop {
                native_frame: true,
                owner: Access::Ready,
                ..Default::default()
            };
            let t = Instant::now();
            let plan = DockPlan::ReplaceNative;
            session.sync(plan, true, t, &mut host);
            assert_eq!(session.sync(plan, true, t, &mut host), "leased");
            host.launcher = true;
            host.native_frame = false;
            assert_eq!(session.sync(plan, true, t + Duration::from_secs(2), &mut host), "leased");
            assert!(!session.shown());
            host.launcher = false;
            host.fullscreen = true;
            assert_eq!(session.sync(plan, true, t + Duration::from_secs(4), &mut host), "leased");
            host.fullscreen = false;
            // Auto-hide also retains a healthy lease without visible proof.
            assert_eq!(session.sync(plan, true, t + Duration::from_secs(6), &mut host), "leased");
            assert_eq!(session.sync(plan, true, t + Duration::from_secs(7), &mut host), "leased");
            assert!(!session.shown());
            host.owner = owner;
            host.route = route;
            session.sync(next, true, t + Duration::from_secs(8), &mut host);
            assert_eq!(host.changes, [true, true, true, true, true, false]);
            host.owner = Access::Ready;
            host.route = Access::Ready;
            host.fullscreen = true;
            session.sync(plan, true, t + Duration::from_secs(10), &mut host);
            assert_eq!(host.changes.last(), Some(&false)); // No hidden reacquire.
        }
    }

    #[test]
    fn all_apps_to_slow_settings_defers_the_native_dock_frame_deadline() {
        for auto_hide in [false, true] {
            let mut session = DockSession::default();
            let mut host = Desktop {
                native_frame: true,
                owner: Access::Ready,
                ..Default::default()
            };
            let start = Instant::now();
            let plan = DockPlan::ReplaceNative;
            session.sync(plan, auto_hide, start, &mut host);
            assert_eq!(session.sync(plan, auto_hide, start, &mut host), "leased");
            host.launcher = true;
            host.native_frame = !auto_hide;
            assert_eq!(session.sync(plan, auto_hide, start, &mut host), "leased");
            assert_eq!(session.shown(), !auto_hide);
            assert_eq!(session.keep_edge(), !auto_hide);

            // Settings starts before the launcher is dismissed. Even after
            // dismissal no frame can be requested during cold WebView creation.
            host.settings_opening = true;
            host.native_frame = false;
            host.launcher = false;
            assert_eq!(session.sync(plan, auto_hide, start + Duration::from_secs(1), &mut host), "leased");
            assert_eq!(session.keep_edge(), !auto_hide);
            assert!(!session.shown());
            host.route = Access::Lost; // Coordinator watchdog fails open.
            let resumed = start + 2 * RECOVERY_TTL;
            assert_eq!(session.sync(plan, auto_hide, resumed, &mut host), "recoveryLost");
            assert_eq!(host.changes.last(), Some(&false));
            host.route = Access::Ready;
            session.sync(plan, auto_hide, resumed, &mut host);
            assert!(!session.shown()); // Cannot re-acquire during opening.
            assert_eq!(host.changes.last(), Some(&false));

            // Shown or failed to open ends the handoff; no process restart or
            // Settings save is required to start a fresh Dock turn.
            host.settings_opening = false;
            session.sync(plan, auto_hide, resumed, &mut host);
            assert!(session.shown());
            host.native_frame = true;
            assert_eq!(session.sync(plan, auto_hide, resumed, &mut host), "leased");
            assert_eq!(host.changes.last(), Some(&true));
        }
    }

    #[test]
    fn native_reveal_after_conceal_cannot_keep_a_lease_without_a_current_frame() {
        let mut session = DockSession::default();
        let mut host = Desktop {
            native_frame: true,
            owner: Access::Ready,
            ..Default::default()
        };
        let t = Instant::now();
        let plan = DockPlan::ReplaceNative;
        session.sync(plan, true, t, &mut host);
        assert_eq!(session.sync(plan, true, t, &mut host), "leased");
        host.launcher = true;
        host.native_frame = false;
        session.sync(plan, true, t, &mut host);
        assert!(!session.shown());
        host.launcher = false;
        host.edge = true;
        assert_eq!(session.sync(plan, true, t, &mut host), "leased");
        assert_eq!(session.sync(plan, true, t + RECOVERY_TTL, &mut host), "waitingNative");
        assert_eq!(host.changes, [true, false]);
    }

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
        assert!(!over_shown_dock(
            false,
            || panic!("hidden bounds must not be read"),
            (-550, 421)
        ));
    }

    #[test]
    fn stale_frames_timers_and_input_cannot_cross_a_dock_launcher_dock_roundtrip() {
        let mut d = DockPresentation::default();
        let a = d.begin();
        assert!(!d.accepts_input(DockRenderer::WebView, a));
        assert!(d.accept_frame(DockRenderer::WebView, a));
        assert!(d.accepts_input(DockRenderer::WebView, a));
        d.end();
        assert!(!d.accept_frame(DockRenderer::WebView, a));
        assert!(!d.accepts_input(DockRenderer::WebView, a));
        let b = d.begin();
        assert_ne!(a, b);
        assert!(!d.timeout(a));
        assert!(!d.accept_frame(DockRenderer::WebView, a));
        assert!(!d.accepts_input(DockRenderer::WebView, a));
        assert!(!d.accepts_input(DockRenderer::WebView, b));
        assert!(d.accept_frame(DockRenderer::WebView, b));
        assert!(d.accepts_input(DockRenderer::WebView, b));
        assert!(!d.timeout(b));
    }

    #[test]
    fn native_preview_and_webview_cannot_consume_each_others_paint_or_actions() {
        let mut d = DockPresentation::default();
        let native = d.begin();
        assert!(d.select_native(native));
        assert_eq!(d.current_for(DockRenderer::WebView), None);
        assert!(!d.timeout(native));
        assert!(!d.accept_frame(DockRenderer::WebView, native));
        assert!(!d.accepts_input(DockRenderer::NativeGpui, native));
        assert!(d.accept_frame(DockRenderer::NativeGpui, native));
        assert!(d.accepts_input(DockRenderer::NativeGpui, native));
        assert!(!d.accepts_input(DockRenderer::WebView, native));
        // Even a current, painted native preview cannot refresh the existing
        // WebView taskbar recovery lease.
        d.recovery_button = true;
        assert!(!d.accepts_recovery(native, true));

        // Failover uses a completely new presentation and proof.
        let fallback = d.begin();
        assert!(!d.select_native(fallback));
        assert!(!d.accept_frame(DockRenderer::NativeGpui, fallback));
        assert!(!d.accept_frame(DockRenderer::WebView, native));
        assert!(!d.accepts_recovery(fallback, true));
        assert!(d.accept_frame(DockRenderer::WebView, fallback));
        assert!(d.accepts_recovery(fallback, true));
    }

    #[test]
    fn a_slow_page_rechecks_the_current_layout_but_never_grants_input_on_timeout() {
        let mut d = DockPresentation::default();
        let a = d.begin();
        assert!(d.timeout(a));
        assert!(d.needs_sync_measure());
        assert!(!d.accepts_input(DockRenderer::WebView, a));
        assert!(d.accept_frame(DockRenderer::WebView, a));
        assert!(!d.needs_sync_measure());
        let b = d.begin(); // a fresh show, even before the old page could hide
        assert!(!d.needs_sync_measure());
        assert!(!d.accepts_input(DockRenderer::WebView, b));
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
        assert!(d.accept_frame(DockRenderer::WebView, epoch));
        assert!(!d.accepts_recovery(epoch, false));
        assert!(d.accepts_recovery(epoch, true));
        let t = Instant::now();
        assert!(!recent_recovery(None, t));
        assert!(recent_recovery(Some(t), t));
        assert!(!recent_recovery(Some(t), t + RECOVERY_TTL));
        d.end();
        assert!(!d.accepts_recovery(epoch, true));
        let next = d.begin();
        assert!(!d.accept_frame(DockRenderer::WebView, epoch));
        assert!(d.accept_frame(DockRenderer::WebView, next));
        d.recovery_button = false;
        assert!(!d.accepts_recovery(next, true));
    }

    #[test]
    fn desktop_switches_are_independent_in_both_builds() {
        for gpui in [false, true] {
            for bar in [false, true] {
                for old_flag in [false, true] {
                    let mode = ShellMode::from_startup(bar, gpui, old_flag, None);
                    assert!(!mode.requested(None, false));
                    for dock in [false, true] {
                        let requested = mode.requested(Some(dock), true);
                        let plan = mode.plan(requested, true, || true);
                        assert_eq!(plan.enabled(), dock);
                        assert_eq!(plan.recovery(), dock);
                        assert!(!mode.plan(requested, true, || false).enabled());
                        assert!(!mode.plan(requested, false, || true).enabled());
                    }
                }
            }
        }
    }

    #[test]
    fn dormant_legacy_gates_do_not_turn_into_new_dock_requests() {
        let normal = ShellMode::from_startup(false, false, false, None);
        assert_eq!(
            normal.plan(false, true, || panic!("no monitor poll while off")),
            DockPlan::Off
        );
        assert!(!normal.requested(None, true));
        assert!(ShellMode::from_startup(true, false, false, None).requested(None, true));
        assert!(!ShellMode::from_startup(true, true, false, None).requested(None, true));
        assert!(!ShellMode::from_startup(true, false, true, Some("replace")).requested(None, true));
        let explicit = ShellMode::from_startup(false, true, false, Some("replace"));
        assert!(explicit.requested(None, true));
        assert!(!explicit.requested(Some(false), true)); // restored, even with the old flag
    }

    #[test]
    fn comparison_preview_cannot_acquire_explorer() {
        for preview in ["1", "true"] {
            let mode = ShellMode::from_startup(true, true, false, Some(preview));
            for saved in [false, true] {
                let plan = mode.plan(saved, true, || {
                    panic!("comparison must not query the shell")
                });
                assert_eq!(plan, DockPlan::Compare);
                assert!(mode.keep_tray);
                assert!(!plan.recovery());
            }
        }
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
