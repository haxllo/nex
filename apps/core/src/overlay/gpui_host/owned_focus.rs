//! Foreground ownership is not keyboard focus. Win32 sends characters to the
//! focus HWND on the active input queue. All operations run on the owner thread.
pub(super) trait Target {
    fn visible(&self) -> bool;
    fn foreground(&self) -> bool;
    fn bring_forward(&mut self);
    fn active(&self) -> bool;
    fn activate(&mut self);
    fn focused(&self) -> bool;
    fn focus(&mut self);
}

pub(super) fn acquire(target: &mut impl Target) -> bool {
    if !target.visible() {
        return false;
    }
    if !target.foreground() {
        target.bring_forward();
    }
    focus_if_foreground(target)
}

/// React to a WM_ACTIVATE delivered after SetForegroundWindow returned. An
/// activation notification is not permission to take the foreground again.
pub(super) fn focus_if_foreground(target: &mut impl Target) -> bool {
    // Don't direct keyboard input to a background/hidden window when Windows
    // rejects a foreground request or a later user action wins the race.
    if !target.foreground() || !target.visible() {
        return false;
    }
    if !target.active() {
        target.activate();
    }
    if target.foreground() && !target.focused() {
        target.focus();
    }
    target.foreground() && target.active() && target.focused()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Stub {
        visible: bool,
        foreground: bool,
        active: bool,
        focus: bool,
        allow_foreground: bool,
        calls: Vec<&'static str>,
    }
    impl Target for Stub {
        fn visible(&self) -> bool {
            self.visible
        }
        fn foreground(&self) -> bool {
            self.foreground
        }
        fn bring_forward(&mut self) {
            self.calls.push("foreground");
            self.foreground = self.allow_foreground;
        }
        fn active(&self) -> bool {
            self.active
        }
        fn activate(&mut self) {
            self.calls.push("activate");
            self.active = true;
        }
        fn focused(&self) -> bool {
            self.focus
        }
        fn focus(&mut self) {
            self.calls.push("focus");
            self.focus = true;
        }
    }
    #[test]
    fn already_foreground_without_keyboard_focus_repairs_the_actual_input_target() {
        let mut hwnd = Stub {
            visible: true,
            foreground: true,
            active: true,
            ..Default::default()
        };
        assert!(acquire(&mut hwnd));
        assert_eq!(hwnd.calls, ["focus"]);
        assert!(acquire(&mut hwnd));
        assert_eq!(hwnd.calls, ["focus"]); // a scheduled retry doesn't disturb a healthy input
    }
    #[test]
    fn delayed_activation_never_takes_foreground_from_another_app() {
        let mut hwnd = Stub {
            visible: true,
            allow_foreground: true,
            ..Default::default()
        };
        assert!(!focus_if_foreground(&mut hwnd));
        assert!(hwnd.calls.is_empty());
        hwnd.foreground = true;
        assert!(focus_if_foreground(&mut hwnd));
        assert_eq!(hwnd.calls, ["activate", "focus"]);
    }
    #[test]
    fn opening_activates_then_focuses_and_never_focuses_a_denied_or_hidden_window() {
        let mut hwnd = Stub {
            visible: true,
            allow_foreground: true,
            ..Default::default()
        };
        assert!(acquire(&mut hwnd));
        assert_eq!(hwnd.calls, ["foreground", "activate", "focus"]);
        let mut denied = Stub {
            visible: true,
            ..Default::default()
        };
        assert!(!acquire(&mut denied));
        assert_eq!(denied.calls, ["foreground"]);
        let mut hidden = Stub::default();
        assert!(!acquire(&mut hidden));
        assert!(hidden.calls.is_empty());
    }
}
