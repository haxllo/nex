//! Reserve the bottom work-area strip while the Dock is pinned (auto-hide off),
//! so maximized windows stop above it instead of sitting behind its clicks.
use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{ABE_BOTTOM, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage},
        WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
};

thread_local! {
    static RESERVATION: RefCell<Option<BottomReservation>> = const { RefCell::new(None) };
}

static RESERVED_PX: AtomicI32 = AtomicI32::new(0);

/// Height currently removed from the bottom work area by this reservation.
pub(super) fn reserved_bottom_px() -> i32 {
    RESERVED_PX.load(Ordering::Acquire)
}

struct BottomReservation {
    hwnd: HWND,
    last: Option<RECT>,
}

impl Drop for BottomReservation {
    fn drop(&mut self) {
        RESERVED_PX.store(0, Ordering::Release);
        unsafe {
            let mut data = APPBARDATA {
                cbSize: size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                ..Default::default()
            };
            SHAppBarMessage(ABM_REMOVE, &mut data);
            DestroyWindow(self.hwnd);
        }
    }
}

fn data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    }
}

fn monitor_rect(owner: HWND) -> Option<RECT> {
    unsafe {
        let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        (GetMonitorInfoW(monitor, &mut info) != 0).then_some(info.rcMonitor)
    }
}

impl BottomReservation {
    fn acquire(owner: HWND) -> Option<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                windows_sys::w!("STATIC"),
                windows_sys::w!("Nex Dock work area"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if hwnd.is_null() {
                return None;
            }
            let mut registration = data(hwnd);
            if SHAppBarMessage(ABM_NEW, &mut registration) == 0 {
                DestroyWindow(hwnd);
                return None;
            }
            let mut reservation = Self { hwnd, last: None };
            reservation.refresh(owner)?;
            Some(reservation)
        }
    }

    fn refresh(&mut self, owner: HWND) -> Option<()> {
        unsafe {
            let monitor = monitor_rect(owner)?;
            let dpi = GetDpiForWindow(owner).max(96) as i32;
            let height = ((super::model::STRIP
                + super::model::BOTTOM_GAP
                + super::model::RESERVE_GAP)
                * dpi as f32
                / 96.)
                .round() as i32;
            let mut query = APPBARDATA {
                uEdge: ABE_BOTTOM,
                rc: monitor,
                ..data(self.hwnd)
            };
            SHAppBarMessage(ABM_QUERYPOS, &mut query);
            query.rc.top = query.rc.bottom - height;
            let same = self.last.is_some_and(|last| {
                last.left == query.rc.left
                    && last.top == query.rc.top
                    && last.right == query.rc.right
                    && last.bottom == query.rc.bottom
            });
            if same {
                return Some(());
            }
            let mut set = APPBARDATA {
                uEdge: ABE_BOTTOM,
                rc: query.rc,
                ..data(self.hwnd)
            };
            SHAppBarMessage(ABM_SETPOS, &mut set);
            RESERVED_PX.store((set.rc.bottom - set.rc.top).max(0), Ordering::Release);
            self.last = Some(set.rc);
            Some(())
        }
    }
}

/// Keep the bottom edge reserved while `on`, using `owner` to choose the
/// monitor. Must be called on the runtime UI thread.
pub(super) fn sync(owner: isize, on: bool) {
    let owner = owner as HWND;
    RESERVATION.with(|slot| {
        if !on {
            slot.borrow_mut().take();
            return;
        }
        if owner.is_null() {
            return;
        }
        if let Some(reservation) = slot.borrow_mut().as_mut() {
            let _ = reservation.refresh(owner);
        } else if let Some(reservation) = BottomReservation::acquire(owner) {
            *slot.borrow_mut() = Some(reservation);
        }
    });
}
