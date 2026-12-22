//! Coalesce owner-thread commands without letting a stale reveal or focus retry
//! cross an authoritative host show generation. Independent of UI/Win32.
/// GPUI's close callback is application-wide and fires *after* removing
/// the closed window. Notify once for the registered owner, never a sibling.
pub(super) fn take_closed_owner<T: PartialEq>(owner: &mut Option<T>, remaining: &[T]) -> bool {
    if owner.as_ref().is_some_and(|id| !remaining.contains(id)) {
        owner.take();
        true
    } else {
        false
    }
}

use super::super::model::LauncherEntry;

#[derive(Clone, Copy)]
pub(super) enum PanelCommand {
    Visibility(bool),
    /// Authoritative host show ID; stale owner work must never refocus a later session.
    OwnedShow(u64, LauncherEntry),
    Refocus,
    RetryFocus(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PanelAction {
    None,
    Show(u64, LauncherEntry),
    Hide,
    Focus,
    RetryFocus,
}

impl PanelAction {
    pub(super) fn resets_hover(&self) -> bool {
        matches!(self, Self::Hide | Self::Show(..))
    }
}

/// Dock wakes are coalesced. A changed epoch is a new presentation even
/// if the owner never observed the intervening park (epoch zero).
pub(super) fn dock_hover_boundary(previous: &mut u32, desired: u32) -> bool {
    std::mem::replace(previous, desired) != desired
}

#[derive(Default, Clone, Copy)]
pub(super) struct PanelVisibility {
    visible: bool,
    generation: u64,
    show_id: Option<u64>,
    entry: LauncherEntry,
}

impl PanelVisibility {
    pub(super) fn accepts_native(&self, requested: bool, id: u64) -> bool {
        requested && self.visible && self.show_id == Some(id)
    }

    pub(super) fn apply(
        &mut self,
        commands: impl IntoIterator<Item = PanelCommand>,
    ) -> PanelAction {
        let previous = *self;
        let mut focus = None;
        for command in commands {
            match command {
                PanelCommand::OwnedShow(id, entry) if self.show_id != Some(id) || !self.visible => {
                    self.visible = true;
                    self.show_id = Some(id);
                    self.entry = entry;
                    self.generation = self.generation.wrapping_add(1);
                }
                PanelCommand::Visibility(visible) if visible != self.visible => {
                    self.visible = visible;
                    self.show_id = None;
                    self.entry = LauncherEntry::Direct;
                    self.generation = self.generation.wrapping_add(1);
                }
                PanelCommand::Refocus if self.visible => focus = Some((self.generation, false)),
                PanelCommand::RetryFocus(generation)
                    if self.visible && generation == self.generation =>
                {
                    if focus != Some((generation, false)) {
                        focus = Some((generation, true));
                    }
                }
                _ => {}
            }
        }
        if self.visible && self.generation != previous.generation {
            PanelAction::Show(self.generation, self.entry)
        } else if !self.visible && previous.visible {
            PanelAction::Hide
        } else if self.visible {
            match focus {
                Some((generation, true)) if generation == self.generation => PanelAction::RetryFocus,
                Some((generation, false)) if generation == self.generation => PanelAction::Focus,
                _ => PanelAction::None,
            }
        } else {
            PanelAction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn losing_launcher_releases_focus_commands_while_surviving_tools_stay_open() {
        let mut launcher = Some(10);
        // A dock or bar closing while the launcher exists leaves focus alone.
        assert!(!take_closed_owner(&mut launcher, &[10, 12]));
        // The launcher closes, but the dock stays up: its HWND is not a
        // substitute. Shut off the launcher's command/focus receiver now.
        assert!(take_closed_owner(&mut launcher, &[12]));
        assert!(!take_closed_owner(&mut launcher, &[]));
    }

    #[test]
    fn gpui_hover_resets_on_real_and_coalesced_boundaries_not_on_focus_or_refresh() {
        use PanelCommand::*;
        let mut panel = PanelVisibility::default();
        assert!(panel.apply([OwnedShow(1, LauncherEntry::Direct)]).resets_hover());
        assert!(!panel.apply([Refocus]).resets_hover());
        assert!(panel.apply([Visibility(false), OwnedShow(2, LauncherEntry::Direct)]).resets_hover());
        assert!(!panel.apply([RetryFocus(1)]).resets_hover());
        assert!(panel.apply([Visibility(false)]).resets_hover());

        let mut dock = 10;
        assert!(!dock_hover_boundary(&mut dock, 10)); // ordinary refresh
        assert!(dock_hover_boundary(&mut dock, 11)); // rapid hide/reveal
        assert!(!dock_hover_boundary(&mut dock, 11)); // allow fresh hover
        assert!(dock_hover_boundary(&mut dock, 0)); // park
        assert!(!dock_hover_boundary(&mut dock, 0)); // parked heartbeat
        assert!(dock_hover_boundary(&mut dock, 12)); // reveal
    }

    #[test]
    fn gpui_owned_show_is_cancelled_by_hide_or_a_new_host_generation() {
        let mut owner = PanelVisibility::default();
        assert_eq!(
            owner.apply([PanelCommand::OwnedShow(42, LauncherEntry::Direct)]),
            PanelAction::Show(1, LauncherEntry::Direct)
        );
        assert!(owner.accepts_native(true, 42));
        assert!(!owner.accepts_native(false, 42)); // hide requested while preparing
        assert!(!owner.accepts_native(true, 43)); // reopened before this owner turn
        assert_eq!(
            owner.apply([PanelCommand::Visibility(false), PanelCommand::OwnedShow(43, LauncherEntry::Direct)]),
            PanelAction::Show(3, LauncherEntry::Direct)
        );
        assert_eq!(
            owner.apply([PanelCommand::RetryFocus(1)]),
            PanelAction::None
        );
        assert!(owner.accepts_native(true, 43));
        assert_eq!(
            owner.apply([PanelCommand::OwnedShow(43, LauncherEntry::Direct)]),
            PanelAction::None
        );
    }
    #[test]
    fn cold_native_hide_and_stale_refocus_never_reveal() {
        let mut owner = PanelVisibility::default();
        assert_eq!(
            owner.apply([
                PanelCommand::OwnedShow(1, LauncherEntry::Direct),
                PanelCommand::Refocus,
                PanelCommand::Visibility(false)
            ]),
            PanelAction::None
        );
        assert!(!owner.accepts_native(true, 1));
        assert_eq!(
            owner.apply([PanelCommand::RetryFocus(1)]),
            PanelAction::None
        );
    }
    #[test]
    fn entry_is_scoped_to_current_owned_show() {
        let mut owner = PanelVisibility::default();
        use LauncherEntry::*;
        use PanelCommand::*;
        assert_eq!(owner.apply([OwnedShow(1, DockAllApps)]), PanelAction::Show(1, DockAllApps));
        assert_eq!(owner.apply([OwnedShow(1, AppBarSearch)]), PanelAction::None);
        assert_eq!(owner.apply([Visibility(false), OwnedShow(2, AppBarSearch)]), PanelAction::Show(3, AppBarSearch));
        assert_eq!(owner.apply([Visibility(false), OwnedShow(3, Direct)]), PanelAction::Show(5, Direct));
    }

}
