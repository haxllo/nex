//! Host-owned native launcher Power menu. No UI string is an executable action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Lock,
    SignOut,
    Sleep,
    Restart,
    Shutdown,
}

impl Action {
    pub(crate) const ALL: [Self; 5] = [
        Self::Lock,
        Self::SignOut,
        Self::Sleep,
        Self::Restart,
        Self::Shutdown,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::SignOut => "Log out",
            Self::Sleep => "Sleep",
            Self::Restart => "Restart",
            Self::Shutdown => "Shut down",
        }
    }

    pub(crate) fn requires_confirmation(self) -> bool {
        matches!(self, Self::Restart | Self::Shutdown | Self::SignOut)
    }

    pub(crate) fn id(self) -> &'static str {
        use crate::action_registry::*;
        match self {
            Self::Lock => ACTION_LOCK_ID,
            Self::SignOut => ACTION_SIGN_OUT_ID,
            Self::Sleep => ACTION_SLEEP_ID,
            Self::Restart => ACTION_RESTART_ID,
            Self::Shutdown => ACTION_SHUTDOWN_ID,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Closed,
    Choices,
    Confirm(Action),
}

impl Page {
    /// Natural CSS height of the corresponding WebView surface, in DIPs.
    pub(crate) fn height(self) -> Option<f64> {
        match self {
            Self::Closed => None,
            Self::Choices => Some(157.),
            Self::Confirm(_) => Some(189.),
        }
    }

    /// The first selection is non-destructive on every menu page.
    pub(crate) fn initial_choice(self) -> usize {
        usize::from(matches!(self, Self::Confirm(_)))
    }

    pub(crate) fn entries(self) -> usize {
        match self {
            Self::Closed => 0,
            Self::Choices => 6,
            Self::Confirm(_) => 2,
        }
    }

    pub(crate) fn at(self, index: usize) -> Option<Intent> {
        match (self, index) {
            (Self::Choices, 0) | (Self::Confirm(_), 1) => Some(Intent::Back),
            (Self::Choices, n) => Action::ALL
                .get(n.checked_sub(1)?)
                .copied()
                .map(Intent::Choose),
            (Self::Confirm(_), 0) => Some(Intent::Accept),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Open,
    Back,
    Choose(Action),
    Accept,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub(crate) show: u64,
    pub(crate) revision: u64,
    pub(crate) page: Page,
}

impl Snapshot {
    pub(crate) fn current(self, show: u64) -> Self {
        if self.show == show {
            self
        } else {
            Self {
                show,
                ..Self::default()
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        self.page = Page::Closed;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Produce an effect only after validating the exact page that was painted.
    /// Consume the revision before returning, so replay cannot execute twice.
    pub(crate) fn apply(&mut self, expected: Self, intent: Intent) -> Option<Option<Action>> {
        if *self != expected {
            return None;
        }
        let (next, effect) = match (self.page, intent) {
            (Page::Closed, Intent::Open) => (Page::Choices, None),
            (Page::Choices, Intent::Back) => (Page::Closed, None),
            (Page::Choices, Intent::Choose(a)) if a.requires_confirmation() => {
                (Page::Confirm(a), None)
            }
            (Page::Choices, Intent::Choose(a)) => (Page::Closed, Some(a)),
            (Page::Confirm(_), Intent::Back) => (Page::Choices, None),
            (Page::Confirm(a), Intent::Accept) => (Page::Closed, Some(a)),
            _ => return None,
        };
        self.page = next;
        self.revision = self.revision.wrapping_add(1);
        Some(effect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpui_power_requires_the_same_painted_confirmation_and_consumes_it_once() {
        for action in Action::ALL {
            let mut state = Snapshot::default().current(12);
            assert_eq!(state.apply(state, Intent::Accept), None);
            assert_eq!(state.apply(state, Intent::Open), Some(None));
            let choices = state;
            let selected = state.apply(choices, Intent::Choose(action));
            if action.requires_confirmation() {
                assert_eq!(selected, Some(None));
                assert_eq!(state.page, Page::Confirm(action));
                let old = state;
                assert_eq!(state.apply(choices, Intent::Accept), None);
                assert_eq!(state.apply(state, Intent::Back), Some(None));
                assert_eq!(state.apply(state, Intent::Choose(action)), Some(None));
                assert_eq!(state.apply(old, Intent::Accept), None);
                let ack = state;
                assert_eq!(state.apply(ack, Intent::Accept), Some(Some(action)));
                assert_eq!(state.apply(ack, Intent::Accept), None);
            } else {
                assert_eq!(selected, Some(Some(action)));
            }
            assert_eq!(state.page, Page::Closed);
        }
    }
    #[test]
    fn gpui_power_default_choice_always_backs_out_without_executing() {
        for page in std::iter::once(Page::Choices).chain(Action::ALL.into_iter().map(Page::Confirm))
        {
            let mut state = Snapshot {
                page,
                ..Default::default()
            };
            let choice = page.at(page.initial_choice()).unwrap();
            assert_eq!(choice, Intent::Back);
            assert_eq!(state.apply(state, choice), Some(None));
        }
    }

    #[test]
    fn gpui_power_cannot_confirm_across_hide_reopen_or_after_reset() {
        let mut state = Snapshot::default().current(4);
        state.apply(state, Intent::Open);
        state.apply(state, Intent::Choose(Action::Restart));
        let ack = state;
        state.reset();
        assert_eq!(state.apply(ack, Intent::Accept), None);
        let mut reopened = ack.current(5);
        assert_eq!(reopened.page, Page::Closed);
        assert_eq!(reopened.apply(ack, Intent::Accept), None);
        assert_eq!(Page::Confirm(Action::SignOut).at(1), Some(Intent::Back));
    }
}
