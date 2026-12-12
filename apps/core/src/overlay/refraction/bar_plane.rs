//! A system-composited strip must sample the desktop, not the old DXGI bar
//! pane. The worker alone destroys its HWND; the owner waits for that fact,
//! never for a timer or a global "last frame" flag. No capture or AppBar
//! registration belongs to this gate.
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};

static PARK_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Gate {
    park: Option<usize>,
    worker: bool,
}

impl Gate {
    fn acquire_worker(&mut self) -> bool {
        if self.park.is_some() || self.worker {
            return false;
        }
        self.worker = true;
        true
    }

    #[cfg(any(test, feature = "gpui-panel"))]
    fn request(&mut self, token: usize) -> bool {
        if token == 0 || self.park.is_some() {
            return false;
        }
        self.park = Some(token);
        true
    }

    #[cfg(any(test, feature = "gpui-panel"))]
    fn ready(&self, token: usize) -> bool {
        self.park == Some(token) && !self.worker
    }

    #[cfg(any(test, feature = "gpui-panel"))]
    fn release(&mut self, token: usize) {
        if self.park == Some(token) {
            self.park = None;
        }
    }
}

static STATE: Mutex<Gate> = Mutex::new(Gate {
    park: None,
    worker: false,
});
fn gate() -> MutexGuard<'static, Gate> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(feature = "gpui-panel")]
pub(in crate::overlay) struct Park(usize);
#[cfg(feature = "gpui-panel")]
impl Park {
    pub(in crate::overlay) fn request(token: usize) -> Option<Self> {
        let mut g = gate();
        if !g.request(token) {
            return None;
        }
        PARK_REQUESTED.store(true, Ordering::Release);
        Some(Self(token))
    }
    pub(in crate::overlay) fn ready(&self) -> bool {
        gate().ready(self.0)
    }
}
#[cfg(feature = "gpui-panel")]
impl Drop for Park {
    fn drop(&mut self) {
        let mut g = gate();
        g.release(self.0);
        PARK_REQUESTED.store(g.park.is_some(), Ordering::Release);
    }
}

pub(super) fn requested() -> bool {
    PARK_REQUESTED.load(Ordering::Acquire)
}

/// Owns exactly one bar companion, never the launcher glass window. Reserving
/// before CreateWindowEx closes the race with a native handoff during creation.
#[cfg(windows)]
pub(super) struct WorkerPane(super::GlassWindow);

#[cfg(windows)]
impl WorkerPane {
    pub(super) fn create(owner: isize, w: u32, h: u32) -> Result<Option<Self>, String> {
        if !gate().acquire_worker() {
            return Ok(None);
        }
        match super::GlassWindow::create(owner, w, h) {
            Ok(window) => Ok(Some(Self(window))),
            Err(e) => {
                gate().worker = false;
                Err(e)
            }
        }
    }
    pub(super) fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        self.0.hwnd()
    }
    pub(super) fn show(&self, on: bool) {
        self.0.show(on);
    }
}
#[cfg(windows)]
impl Drop for WorkerPane {
    fn drop(&mut self) {
        // We are on the creating worker thread; don't acknowledge a pane that
        // could still be composed. On an unexpected failure, fail closed.
        if unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd()) }.is_ok() {
            gate().worker = false;
        } else {
            crate::logging::warn(
                "[nex][bar] companion destruction failed; system backdrop handoff disabled",
            );
        }
    }
}

#[cfg(test)]
mod gpui_bar_plane_tests {
    use super::Gate;
    #[test]
    fn no_handoff_until_existing_worker_hwnd_is_gone() {
        let mut g = Gate::default();
        assert!(g.acquire_worker());
        assert!(g.request(7));
        assert!(!g.ready(7));
        assert!(!g.acquire_worker());
        g.worker = false;
        assert!(g.ready(7));
        assert!(!g.acquire_worker());
        g.release(7);
        assert!(g.acquire_worker());
    }
    #[test]
    fn stale_or_absent_generations_cannot_acquire_or_release_a_park() {
        let mut g = Gate::default();
        assert!(!g.request(0));
        assert!(g.request(4));
        assert!(g.ready(4));
        g.release(4);
        assert!(g.request(5));
        g.release(4);
        assert!(g.ready(5));
        assert!(!g.ready(4));
        assert!(!g.request(6));
    }
}
