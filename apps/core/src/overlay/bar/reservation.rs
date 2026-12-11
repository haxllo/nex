//! One shell reservation for one window. Preparing a renderer may position its
//! hidden HWND, but only a ready bar may acquire the desktop edge. Neither the
//! page nor the popup hit region belongs to this owner.

trait ShellEdge {
    fn remove(&self);
    fn register(&self) -> Result<(), String>;
    fn place(&self, registered: bool, popup_room_dip: i32) -> Result<(), String>;
}

struct Lease<S: ShellEdge> {
    shell: S,
    registered: bool,
}

impl<S: ShellEdge> Lease<S> {
    fn new(shell: S) -> Self {
        Self {
            shell,
            registered: false,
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
        let result = self.shell.place(self.registered, popup_room_dip);
        if result.is_err() {
            self.release();
        }
        result
    }

    fn release(&mut self) {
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
pub(crate) use win32::AppBarReservation;

#[cfg(target_os = "windows")]
mod win32 {
    use super::super::{bar_height_px, bar_rect};
    use super::{Lease, ShellEdge};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::{
        ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, HWND_TOPMOST, SM_CXSCREEN, SWP_NOACTIVATE, SetWindowPos,
    };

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

        pub(crate) fn release(&mut self) {
            self.0.release();
        }
    }

    struct WindowEdge(HWND);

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
        fn remove(&self) {
            unsafe { SHAppBarMessage(ABM_REMOVE, &mut self.data()) };
        }

        fn register(&self) -> Result<(), String> {
            if unsafe { SHAppBarMessage(ABM_NEW, &mut self.data()) } == 0 {
                return Err("the shell refused a new AppBar for the top edge".into());
            }
            Ok(())
        }

        fn place(&self, registered: bool, popup_room_dip: i32) -> Result<(), String> {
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
                unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) };
            }
            let rect = data.rc;
            if rect.right <= rect.left || rect.bottom <= rect.top {
                return Err("the shell returned an empty AppBar strip".into());
            }
            // The renderer is responsible for limiting hit testing to its
            // strip and any open popup within this extra window area.
            let popup_room = (popup_room_dip.max(0) * dpi.max(96) as i32 + 48) / 96;
            unsafe {
                SetWindowPos(
                    self.0,
                    Some(HWND_TOPMOST),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    height + popup_room,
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
        fn place(&self, registered: bool, room: i32) -> Result<(), String> {
            assert_eq!(registered, self.owns.get());
            self.calls.borrow_mut().push(Place(registered, room));
            if self.fail_place.get() {
                return Err("placement failed".into());
            }
            Ok(())
        }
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
