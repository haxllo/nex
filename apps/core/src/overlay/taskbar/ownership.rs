//! Explorer's saved preference belongs to the whole ownership interval, not
//! a particular Explorer HWND. Keep it through shell restarts and failed restores.
pub(super) fn sole_primary<H: PartialEq>(single_monitor: bool, handles: &[H], primary: H) -> bool {
    single_monitor && matches!(handles, [only] if *only == primary)
}

pub(super) trait Shell {
    type Identity: Eq + Copy;
    fn primary(&mut self) -> Option<Self::Identity>;
    fn auto_hide(&self) -> bool;
    fn set_auto_hide(&mut self, id: Self::Identity, on: bool) -> bool;
    fn visible(&mut self, show: bool) -> bool;
    fn save(&mut self, prior: bool) -> bool;
    fn forget(&mut self);
}

pub(super) struct Ownership<I> {
    prior: Option<bool>,
    recover_first: bool,
    owner: Option<I>,
}

impl<I: Copy + Eq> Ownership<I> {
    pub(super) fn new(marker: Option<bool>) -> Self {
        Self {
            prior: marker,
            recover_first: marker.is_some(),
            owner: None,
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.prior.is_some()
    }

    pub(super) fn reconcile<S: Shell<Identity = I>>(
        &mut self,
        shell: &mut S,
        wanted: bool,
    ) -> bool {
        if self.recover_first || !wanted {
            self.owner = None;
            let Some(prior) = self.prior else {
                return true;
            };
            let restored = shell
                .primary()
                .is_some_and(|id| shell.set_auto_hide(id, prior));
            let reachable = shell.visible(true);
            if restored && reachable {
                shell.forget();
                self.prior = None;
            }
            self.recover_first = self.prior.is_some();
            return restored && reachable;
        }
        let Some(id) = shell.primary() else {
            self.owner = None;
            if self.prior.is_some() {
                shell.visible(true);
            }
            return false;
        };
        if self.prior.is_none() {
            let previous = shell.auto_hide();
            if !shell.save(previous) {
                return false;
            }
            self.prior = Some(previous);
        }
        if self.owner != Some(id) {
            if !shell.set_auto_hide(id, true) {
                self.owner = None;
                self.recover_first = true;
                self.reconcile(shell, false);
                return false;
            }
            self.owner = Some(id);
        }
        if !shell.visible(false) {
            // Partially applied visibility is not a successful takeover.
            self.recover_first = true;
            self.reconcile(shell, false);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_never_hides_a_secondary_taskbar_during_a_display_change() {
        assert!(sole_primary(true, &[10], 10));
        assert!(!sole_primary(true, &[10, 11], 10)); // stale topology, secondary appeared
        assert!(!sole_primary(true, &[11], 10)); // Explorer restarted during enumeration
        assert!(!sole_primary(false, &[10], 10)); // secondary has no taskbar of its own
        assert!(!sole_primary(true, &[], 10));
    }

    #[derive(Default)]
    struct Fake {
        primary: Option<u32>,
        preference: bool,
        marker: Option<bool>,
        refuse_save: bool,
        refuse_apply: bool,
        refuse_hide: bool,
        visibility: Vec<bool>,
        writes: Vec<(u32, bool)>,
    }
    impl Shell for Fake {
        type Identity = u32;
        fn primary(&mut self) -> Option<u32> {
            self.primary
        }
        fn auto_hide(&self) -> bool {
            self.preference
        }
        fn set_auto_hide(&mut self, id: u32, on: bool) -> bool {
            self.writes.push((id, on));
            if self.refuse_apply {
                return false;
            }
            self.preference = on;
            true
        }
        fn visible(&mut self, show: bool) -> bool {
            self.visibility.push(show);
            show || !self.refuse_hide
        }
        fn save(&mut self, prior: bool) -> bool {
            if self.refuse_save {
                return false;
            }
            assert_eq!(self.marker.replace(prior), None);
            true
        }
        fn forget(&mut self) {
            self.marker = None;
        }
    }
    #[test]
    fn disabled_or_unjournaled_session_never_changes_explorer() {
        let mut shell = Fake {
            primary: Some(1),
            refuse_save: true,
            ..Fake::default()
        };
        let mut gate = Ownership::new(None);
        gate.reconcile(&mut shell, false);
        gate.reconcile(&mut shell, true);
        assert!(shell.writes.is_empty() && shell.visibility.is_empty() && shell.marker.is_none());
    }
    #[test]
    fn live_renewals_do_not_write_settings_again_and_release_preserves_original_option() {
        for previous in [false, true] {
            let mut shell = Fake {
                primary: Some(1),
                preference: previous,
                ..Fake::default()
            };
            let mut gate = Ownership::new(None);
            gate.reconcile(&mut shell, true);
            gate.reconcile(&mut shell, true);
            gate.reconcile(&mut shell, false); // disable, expired proof, EOF, or lost display
            gate.reconcile(&mut shell, false);
            assert_eq!(shell.writes, [(1, true), (1, previous)]);
            assert_eq!(shell.visibility, [false, false, true]);
            assert_eq!(shell.preference, previous);
            assert!(shell.marker.is_none());
        }
    }
    #[test]
    fn explorer_recreation_keeps_the_original_preference_and_rejects_a_refused_takeover() {
        let mut shell = Fake {
            primary: Some(1),
            ..Fake::default()
        };
        let mut gate = Ownership::new(None);
        gate.reconcile(&mut shell, true);
        shell.primary = None;
        gate.reconcile(&mut shell, true);
        assert_eq!(shell.visibility.last(), Some(&true));
        shell.primary = Some(2);
        shell.refuse_apply = true;
        gate.reconcile(&mut shell, true);
        assert_eq!(shell.visibility.last(), Some(&true));
        assert_eq!(shell.marker, Some(false));
        shell.refuse_apply = false;
        gate.reconcile(&mut shell, false);
        assert_eq!(shell.writes.last(), Some(&(2, false)));
        assert!(shell.marker.is_none());
    }
    #[test]
    fn refused_taskbar_visibility_rolls_back_the_shell_preference() {
        let mut shell = Fake {
            primary: Some(1),
            refuse_hide: true,
            ..Fake::default()
        };
        let mut gate = Ownership::new(None);
        gate.reconcile(&mut shell, true);
        assert!(!gate.pending());
        assert_eq!(shell.writes, [(1, true), (1, false)]);
        assert_eq!(shell.visibility, [false, true]);
    }

    #[test]
    fn orphan_marker_is_not_consumed_before_a_successful_restore() {
        let mut shell = Fake {
            primary: None,
            marker: Some(false),
            preference: true,
            ..Fake::default()
        };
        let mut gate = Ownership::new(shell.marker);
        gate.reconcile(&mut shell, true); // shell missing at launch
        assert_eq!(shell.marker, Some(false));
        shell.primary = Some(3);
        gate.reconcile(&mut shell, true); // restore first, never hide on this step
        assert_eq!(shell.visibility, [true, true]);
        assert_eq!(shell.preference, false);
        assert!(shell.marker.is_none());
    }
}
