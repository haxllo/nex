//! A single explicit Settings open/reopen can request the foreground. A
//! background refresh or activation callback never gets that permission.
use super::super::{OwnerKeyboard, owned_focus};
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::HWND,
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
            SW_RESTORE, SW_SHOWNA, SetForegroundWindow, ShowWindow,
        },
    },
};

#[derive(Clone, Copy)]
pub(crate) struct Foreground {
    hwnd: isize,
    input: Option<u32>,
    sampled: Instant,
}

impl Foreground {
    /// Sample after hiding, not before: Windows may activate a different
    /// window during the hide, and the Win-key guard can generate input.
    pub(crate) fn now() -> Self {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        let input = (unsafe { GetLastInputInfo(&mut info) } != 0).then_some(info.dwTime);
        Self {
            hwnd: unsafe { GetForegroundWindow() as isize },
            input,
            sampled: Instant::now(),
        }
    }

    fn permits(self, current: Self, target: isize) -> bool {
        // A newer foreground choice during cold creation wins. Compare for
        // equality only; Windows does not promise monotonic last-input ticks.
        if current.hwnd == target {
            return true;
        }
        match (self.input, current.input) {
            // The OS may change HWNDs without a user action during handoff.
            // But a new keystroke in the *same* other app supersedes us too.
            (Some(previous), Some(now)) => previous == now,
            _ => self.hwnd != 0 && self.hwnd == current.hwnd
                && current.sampled.saturating_duration_since(self.sampled)
                    <= Duration::from_millis(500),
        }
    }

    /// Run on the GPUI owner thread, outside an App/window/entity borrow:
    /// ShowWindow and SetForegroundWindow can synchronously send WM_ACTIVATE.
    pub(super) fn present(self, raw: isize) {
        let mut target = Native(raw as HWND);
        match present(self, &mut target) {
            Outcome::Focused => {}
            Outcome::Superseded => crate::logging::info("[gpui] Settings opened without taking newer foreground"),
            Outcome::Denied => crate::logging::info("[gpui] Settings foreground request not confirmed"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome { Focused, Superseded, Denied }

trait Target {
    fn hwnd(&self) -> isize;
    fn valid(&self) -> bool;
    fn current(&self) -> Foreground;
    fn hidden(&self) -> bool;
    fn minimized(&self) -> bool;
    fn show_inactive(&mut self);
    fn restore(&mut self);
    fn request_foreground(&mut self);
    fn focus_if_foreground(&mut self) -> bool;
}

fn present(intent: Foreground, target: &mut impl Target) -> Outcome {
    if !target.valid() { return Outcome::Denied; }
    if target.hidden() { target.show_inactive(); }
    let current = target.current();
    if !intent.permits(current, target.hwnd()) { return Outcome::Superseded; }
    if target.minimized() { target.restore(); }
    if !target.valid() || target.hidden() || target.minimized() { return Outcome::Denied; }
    let current = target.current();
    if current.hwnd != target.hwnd() {
        if !intent.permits(current, target.hwnd()) { return Outcome::Superseded; }
        target.request_foreground();
    }
    if target.focus_if_foreground() { Outcome::Focused } else { Outcome::Denied }
}

struct Native(HWND);

impl Target for Native {
    fn hwnd(&self) -> isize { self.0 as isize }
    fn valid(&self) -> bool {
        !self.0.is_null() && unsafe {
            GetWindowThreadProcessId(self.0, std::ptr::null_mut()) == GetCurrentThreadId()
        }
    }
    fn current(&self) -> Foreground { Foreground::now() }
    fn hidden(&self) -> bool { unsafe { IsWindowVisible(self.0) == 0 } }
    fn minimized(&self) -> bool { unsafe { IsIconic(self.0) != 0 } }
    fn show_inactive(&mut self) { unsafe { ShowWindow(self.0, SW_SHOWNA); } }
    fn restore(&mut self) { unsafe { ShowWindow(self.0, SW_RESTORE); } }
    fn request_foreground(&mut self) {
        // Respect the system's decision. No AttachThreadInput, topmost
        // placement or retry that could pull focus back after Alt+Tab.
        unsafe { SetForegroundWindow(self.0); }
    }
    fn focus_if_foreground(&mut self) -> bool {
        self.valid() && owned_focus::focus_if_foreground(&mut OwnerKeyboard(self.0))
    }
}

#[cfg(test)]
mod gpui_settings_focus_tests {
    use super::*;

    fn previous() -> Foreground {
        Foreground { hwnd: 1, input: Some(10), sampled: Instant::now() }
    }

    struct Stub {
        active: Foreground,
        hidden: bool,
        minimized: bool,
        grant: bool,
        calls: Vec<&'static str>,
    }
    impl Stub {
        fn new() -> Self {
            Self { active: previous(), hidden: true, minimized: false, grant: true, calls: Vec::new() }
        }
    }
    impl Target for Stub {
        fn hwnd(&self) -> isize { 2 }
        fn valid(&self) -> bool { true }
        fn current(&self) -> Foreground { self.active }
        fn hidden(&self) -> bool { self.hidden }
        fn minimized(&self) -> bool { self.minimized }
        fn show_inactive(&mut self) { self.calls.push("show"); self.hidden = false; }
        fn restore(&mut self) { self.calls.push("restore"); self.minimized = false; }
        fn request_foreground(&mut self) {
            self.calls.push("foreground");
            if self.grant { self.active.hwnd = self.hwnd(); }
        }
        fn focus_if_foreground(&mut self) -> bool {
            if self.active.hwnd != self.hwnd() { return false; }
            self.calls.push("focus");
            true
        }
    }

    #[test]
    fn first_open_and_minimized_reopen_take_keyboard_focus_once() {
        let mut window = Stub::new();
        assert_eq!(present(previous(), &mut window), Outcome::Focused);
        assert_eq!(window.calls, ["show", "foreground", "focus"]);
        window.active = previous();
        window.minimized = true;
        window.calls.clear();
        assert_eq!(present(previous(), &mut window), Outcome::Focused);
        assert_eq!(window.calls, ["restore", "foreground", "focus"]);
        window.calls.clear();
        assert_eq!(present(previous(), &mut window), Outcome::Focused);
        assert_eq!(window.calls, ["focus"]);
    }

    #[test]
    fn new_input_in_same_app_supersedes_cold_open_but_passive_handoff_does_not() {
        let mut window = Stub::new();
        let intent = window.active;
        window.active.input = Some(11);
        assert_eq!(present(intent, &mut window), Outcome::Superseded);
        assert_eq!(window.calls, ["show"]);
        window.calls.clear();
        window.active = Foreground { hwnd: 3, ..intent };
        assert_eq!(present(intent, &mut window), Outcome::Focused);
        assert_eq!(window.calls, ["foreground", "focus"]);
    }

    #[test]
    fn unknown_input_needs_the_same_nonzero_foreground_and_a_fresh_request() {
        let intent = Foreground { input: None, ..previous() };
        assert!(intent.permits(intent, 2));
        assert!(!intent.permits(Foreground { hwnd: 3, ..intent }, 2));
        assert!(!intent.permits(Foreground { hwnd: 0, ..intent }, 2));
        let stale = Foreground { sampled: intent.sampled + Duration::from_millis(501), ..intent };
        assert!(!intent.permits(stale, 2));
        assert!(intent.permits(Foreground { hwnd: 2, ..stale }, 2));
    }

    #[test]
    fn cold_open_yields_to_alt_tab_and_never_retries_a_denial() {
        let mut window = Stub::new();
        window.active = Foreground { hwnd: 3, input: Some(11), ..previous() };
        assert_eq!(present(previous(), &mut window), Outcome::Superseded);
        assert_eq!(window.calls, ["show"]);
        window.calls.clear();
        window.grant = false;
        assert_eq!(present(window.active, &mut window), Outcome::Denied);
        assert_eq!(window.calls, ["foreground"]);
    }
}
