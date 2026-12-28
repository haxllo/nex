//! One shell reservation for one window. Preparing a renderer may position its
//! hidden HWND, but only a ready bar may acquire the desktop edge. Neither the
//! page nor the popup hit region belongs to this owner.

trait ShellEdge {
    type Position: Copy + PartialEq;
    fn query(&self, registered: bool, popup_room_dip: i32) -> Self::Position;
    fn remove(&self);
    fn register(&self) -> Result<(), String>;
    fn commit(&self, registered: bool, position: Self::Position) -> Result<(), String>;
}

struct Lease<S: ShellEdge> {
    shell: S,
    registered: bool,
    // Cache the proposal, not the response. SETPOS can further adjust it.
    last_proposal: Option<S::Position>,
}

impl<S: ShellEdge> Lease<S> {
    fn new(shell: S) -> Self {
        Self {
            shell,
            registered: false,
            last_proposal: None,
        }
    }

    fn acquire(&mut self, popup_room_dip: i32) -> Result<(), String> {
        if !self.registered {
            // The reference branch saw duplicate space after interrupted cycles.
            // Clear a stale slot for this HWND only, before acquiring a new one.
            self.shell.remove();
            self.shell.register()?;
            self.registered = true;
        }
        self.place(popup_room_dip)
    }

    fn place(&mut self, popup_room_dip: i32) -> Result<(), String> {
        self.position(popup_room_dip, false).map(|_| ())
    }

    /// Only the live lease handles notifications. A late delivery must never
    /// register an edge or move the hidden/preparing window.
    fn reflow(&mut self, popup_room_dip: i32) -> Result<bool, String> {
        if !self.registered {
            return Ok(false);
        }
        self.position(popup_room_dip, true)
    }

    fn position(&mut self, popup_room_dip: i32, if_changed: bool) -> Result<bool, String> {
        let proposed = self.shell.query(self.registered, popup_room_dip);
        // ABM_SETPOS itself broadcasts ABN_POSCHANGED. Query a fresh proposal
        // on every drained notification, but do not rebroadcast settled geometry.
        if if_changed && self.last_proposal == Some(proposed) {
            return Ok(false);
        }
        if let Err(error) = self.shell.commit(self.registered, proposed) {
            self.release();
            return Err(error);
        }
        self.last_proposal = Some(proposed);
        Ok(true)
    }

    fn release(&mut self) {
        self.last_proposal = None;
        if std::mem::take(&mut self.registered) {
            self.shell.remove();
        }
    }
}

impl<S: ShellEdge> Drop for Lease<S> {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(target_os = "windows")]
pub(crate) use win32::{
    AppBarReservation, CALLBACK_MESSAGE, callback_pending, notify, take_callback,
};

// Owner-thread state only; a Win32 call can dispatch the callback reentrantly.
// Never borrow the lease (or send another shell message) from the window proc.
#[derive(Default)]
struct Notifications {
    owner: Option<isize>,
    pending: bool,
}

impl Notifications {
    fn bind(&mut self, owner: isize) {
        self.owner = Some(owner);
        self.pending = false;
    }

    fn unbind(&mut self, owner: isize) {
        if self.owner == Some(owner) {
            *self = Self::default();
        }
    }

    fn mark(&mut self, sender: isize) {
        self.pending |= self.owner == Some(sender);
    }

    fn take(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::super::{bar_height_px, bar_rect};
    use super::{Lease, Notifications, ShellEdge};
    use std::cell::RefCell;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::{
        ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, HWND_TOPMOST, SM_CXSCREEN, SWP_NOACTIVATE, SetWindowPos, WM_APP,
    };

    // Private to the NexBar window class, never a broadcast or a renderer message.
    pub(crate) const CALLBACK_MESSAGE: u32 = WM_APP + 1;

    thread_local! {
        static CALLBACK: RefCell<Notifications> = RefCell::new(Notifications::default());
    }

    pub(crate) fn notify(hwnd: HWND, code: usize) {
        if code == windows::Win32::UI::Shell::ABN_POSCHANGED as usize {
            CALLBACK.with_borrow_mut(|state| state.mark(hwnd.0 as isize));
        }
    }

    pub(crate) fn take_callback() -> bool {
        CALLBACK.with_borrow_mut(Notifications::take)
    }

    pub(crate) fn callback_pending() -> bool {
        CALLBACK.with_borrow(|state| state.pending)
    }

    #[cfg(test)]
    #[test]
    fn position_notices_from_the_bar_proc_are_owner_scoped_and_deferred() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};

        let owner = HWND(1_usize as _);
        CALLBACK.with_borrow_mut(|state| state.bind(owner.0 as isize));
        // The private callback branch only queues an owner tick. No shell
        // call or real window is needed (or wanted) in ordinary Windows CI.
        let deliver = |hwnd, code: u32| unsafe {
            super::super::bar_proc(hwnd, CALLBACK_MESSAGE, WPARAM(code as usize), LPARAM(0))
        };
        deliver(owner, ABN_FULLSCREENAPP);
        deliver(HWND(2_usize as _), ABN_POSCHANGED);
        assert!(!callback_pending());
        for _ in 0..12 {
            deliver(owner, ABN_POSCHANGED);
        }
        assert!(callback_pending() && take_callback());
        assert!(!take_callback());
        CALLBACK.with_borrow_mut(|state| state.unbind(owner.0 as isize));
        deliver(owner, ABN_POSCHANGED);
        assert!(!take_callback());
    }

    /// Borrows the bar's HWND, not its renderer. Release or drop this owner
    /// before destroying that HWND. It must not be cloned or shared by bars.
    pub(crate) struct AppBarReservation(Lease<WindowEdge>);

    impl AppBarReservation {
        pub(crate) fn new(hwnd: HWND) -> Self {
            Self(Lease::new(WindowEdge(hwnd)))
        }

        /// Size/position a hidden renderer, or reposition an already owned edge.
        pub(crate) fn place(&mut self, popup_room_dip: i32) -> Result<(), String> {
            self.0.place(popup_room_dip)
        }

        /// Reserve the strip and place the ready renderer without activating it.
        pub(crate) fn acquire(&mut self, popup_room_dip: i32) -> Result<(), String> {
            self.0.acquire(popup_room_dip)
        }

        pub(crate) fn reflow(&mut self, popup_room_dip: i32) -> Result<bool, String> {
            self.0.reflow(popup_room_dip)
        }

        pub(crate) fn release(&mut self) {
            self.0.release();
        }
    }

    struct WindowEdge(HWND);

    #[derive(Clone, Copy, PartialEq)]
    struct Position {
        strip: RECT,
        popup_room: i32,
    }

    impl WindowEdge {
        fn data(&self) -> APPBARDATA {
            APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.0,
                ..Default::default()
            }
        }

        fn monitor_rect(&self) -> RECT {
            let monitor = unsafe { MonitorFromWindow(self.0, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                info.rcMonitor
            } else {
                RECT {
                    right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
                    ..Default::default()
                }
            }
        }
    }

    impl ShellEdge for WindowEdge {
        type Position = Position;

        fn remove(&self) {
            CALLBACK.with_borrow_mut(|state| state.unbind(self.0.0 as isize));
            unsafe { SHAppBarMessage(ABM_REMOVE, &mut self.data()) };
        }

        fn register(&self) -> Result<(), String> {
            let mut data = APPBARDATA {
                uCallbackMessage: CALLBACK_MESSAGE,
                ..self.data()
            };
            if unsafe { SHAppBarMessage(ABM_NEW, &mut data) } == 0 {
                return Err("the shell refused a new AppBar for the top edge".into());
            }
            CALLBACK.with_borrow_mut(|state| state.bind(self.0.0 as isize));
            Ok(())
        }

        fn query(&self, registered: bool, popup_room_dip: i32) -> Position {
            let dpi = unsafe { GetDpiForWindow(self.0) };
            let height = bar_height_px(dpi);
            let mut data = APPBARDATA {
                uEdge: ABE_TOP,
                rc: bar_rect(self.monitor_rect(), height),
                ..self.data()
            };
            if registered {
                // The shell picks the origin/width around other bars. Restore our
                // strip thickness before committing; never reserve popup room.
                unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut data) };
                data.rc.bottom = data.rc.top + height;
            }
            Position {
                strip: data.rc,
                popup_room: (popup_room_dip.max(0) * dpi.max(96) as i32 + 48) / 96,
            }
        }

        fn commit(&self, registered: bool, position: Position) -> Result<(), String> {
            let mut data = APPBARDATA {
                uEdge: ABE_TOP,
                rc: position.strip,
                ..self.data()
            };
            if registered {
                unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
            }
            let rect = data.rc;
            if rect.right <= rect.left || rect.bottom <= rect.top {
                return Err("the shell returned an empty AppBar strip".into());
            }
            // The renderer is responsible for limiting hit testing to its
            // strip and any open popup within this extra window area.
            unsafe {
                SetWindowPos(
                    self.0,
                    Some(HWND_TOPMOST),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top + position.popup_room,
                    SWP_NOACTIVATE,
                )
                .map_err(|e| format!("SetWindowPos failed: {e:?}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum Call {
        Remove,
        Register,
        Place(bool, i32),
    }
    use Call::{Place, Register, Remove};

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<Call>>,
        refuse: Cell<bool>,
        fail_place: Cell<bool>,
        owns: Cell<bool>,
        queries: Cell<usize>,
        peer_top: Cell<i32>,
    }

    impl ShellEdge for &Fake {
        fn remove(&self) {
            self.calls.borrow_mut().push(Remove);
            self.owns.set(false);
        }
        fn register(&self) -> Result<(), String> {
            self.calls.borrow_mut().push(Register);
            if self.refuse.get() {
                return Err("registration refused".into());
            }
            assert!(!self.owns.replace(true), "duplicate registration");
            Ok(())
        }
        type Position = (i32, i32);
        fn query(&self, registered: bool, room: i32) -> Self::Position {
            assert_eq!(registered, self.owns.get());
            self.queries.set(self.queries.get() + 1);
            (self.peer_top.get(), room)
        }
        fn commit(&self, registered: bool, (_, room): Self::Position) -> Result<(), String> {
            assert_eq!(registered, self.owns.get());
            self.calls.borrow_mut().push(Place(registered, room));
            if self.fail_place.get() {
                return Err("placement failed".into());
            }
            Ok(())
        }
    }

    #[test]
    fn notifications_are_coalesced_and_scoped_to_the_current_owner() {
        let mut signal = Notifications::default();
        signal.mark(1); // hidden/preparing HWND
        assert!(!signal.take());
        signal.bind(1);
        for _ in 0..20 {
            signal.mark(1);
        }
        signal.unbind(9); // wrong owner cannot release/clear this signal
        assert!(signal.take());
        assert!(!signal.take());
        signal.mark(1);
        signal.unbind(1); // discard pending work on teardown
        signal.bind(2);
        signal.mark(1); // stale HWND after fallback/recreation
        assert!(!signal.take());
        signal.mark(2);
        assert!(signal.take());
    }

    #[test]
    fn shell_changes_commit_once_and_echoes_stop_after_query() {
        let shell = Fake::default();
        let mut lease = Lease::new(&shell);
        assert!(!lease.reflow(420).unwrap()); // hidden
        assert_eq!(shell.queries.get(), 0);
        lease.acquire(420).unwrap();
        assert!(!lease.reflow(420).unwrap()); // echo of acquisition
        for top in [45, 72, 0] {
            // peer registered, resized, removed
            shell.peer_top.set(top);
            assert!(lease.reflow(420).unwrap());
            assert!(!lease.reflow(420).unwrap()); // echo of SETPOS
        }
        assert_eq!(shell.queries.get(), 8);
        assert_eq!(
            shell.calls.take(),
            [
                Remove,
                Register,
                Place(true, 420),
                Place(true, 420),
                Place(true, 420),
                Place(true, 420)
            ]
        );
        lease.release();
        assert!(!lease.reflow(420).unwrap());
        assert_eq!(shell.queries.get(), 8);
        lease.acquire(420).unwrap(); // even if new geometry equals last placement
        assert_eq!(
            shell.calls.take(),
            [Remove, Remove, Register, Place(true, 420)]
        );
    }

    #[test]
    fn renderer_preparation_never_claims_desktop_space_even_on_failure() {
        let shell = Fake::default();
        let mut lease = Lease::new(&shell);
        lease.place(420).unwrap();
        shell.fail_place.set(true);
        assert!(lease.place(420).is_err());
        drop(lease);
        assert_eq!(shell.calls.take(), [Place(false, 420); 2]);
    }

    #[test]
    fn repeated_show_and_refresh_do_not_duplicate_registration() {
        let shell = Fake::default();
        let mut lease = Lease::new(&shell);
        lease.acquire(420).unwrap();
        lease.place(420).unwrap();
        lease.acquire(420).unwrap();
        lease.release();
        lease.release();
        drop(lease);
        let place = Place(true, 420);
        assert_eq!(
            shell.calls.take(),
            [Remove, Register, place, place, place, Remove]
        );
        assert!(!shell.owns.get());
    }

    #[test]
    fn fullscreen_or_disable_releases_then_reveal_reacquires_and_drop_releases() {
        let shell = Fake::default();
        let mut lease = Lease::new(&shell);
        let cycle = [Remove, Register, Place(true, 0), Remove];
        for _ in 0..2 {
            lease.acquire(0).unwrap();
            assert!(shell.owns.get());
            lease.release();
            assert!(!shell.owns.get());
            assert_eq!(shell.calls.take(), cycle);
        }
        lease.acquire(0).unwrap();
        drop(lease);
        assert!(!shell.owns.get());
        assert_eq!(shell.calls.take(), cycle);
    }

    #[test]
    fn refused_registration_does_not_place_or_leave_a_phantom_owner() {
        let shell = Fake::default();
        let mut lease = Lease::new(&shell);
        shell.refuse.set(true);
        assert!(lease.acquire(0).is_err());
        lease.release();
        assert!(!shell.owns.get());
        assert_eq!(shell.calls.take(), [Remove, Register]);
        shell.refuse.set(false);
        lease.acquire(0).unwrap();
        assert!(shell.owns.get());
        assert_eq!(shell.calls.take(), [Remove, Register, Place(true, 0)]);
    }

    #[test]
    fn failed_placement_rolls_back_initial_acquisition_and_visible_reposition() {
        let shell = Fake::default();
        let mut lease = Lease::new(&shell);
        let place = Place(true, 420);
        shell.fail_place.set(true);
        assert!(lease.acquire(420).is_err());
        assert!(!shell.owns.get());
        assert_eq!(shell.calls.take(), [Remove, Register, place, Remove]);

        shell.fail_place.set(false);
        lease.acquire(420).unwrap();
        shell.fail_place.set(true);
        assert!(lease.place(420).is_err());
        assert!(!shell.owns.get());
        drop(lease);
        assert_eq!(shell.calls.take(), [Remove, Register, place, place, Remove]);
    }
}
