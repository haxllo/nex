//! Health of the UI event loop used by taskbar recovery and Dock reveal.
use super::shell_surface::RECOVERY_TTL;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static PENDING: AtomicBool = AtomicBool::new(false);
static HANDLED_TICK_US: AtomicU64 = AtomicU64::new(0);

pub(crate) fn interval(dock_active: bool) -> Duration {
    // Preserve the foreground feedback cadence while the Dock is active.
    Duration::from_millis(if dock_active { 50 } else { 500 })
}

fn monotonic_us() -> u64 {
    static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}

fn recent(sent: u64, now: u64) -> bool {
    sent != 0 && now.saturating_sub(sent) < RECOVERY_TTL.as_micros() as u64
}

pub(crate) fn ui_responsive() -> bool {
    recent(HANDLED_TICK_US.load(Ordering::Acquire), monotonic_us())
}

fn reserve(pending: &AtomicBool) -> Option<u64> {
    (!pending.swap(true, Ordering::AcqRel)).then(monotonic_us)
}

/// Keep at most one outstanding message, even if the UI thread stalls.
pub(crate) fn tick_sent() -> Option<u64> {
    reserve(&PENDING)
}

pub(crate) fn tick_handled(sent_us: u64) {
    // Receipt time would give a stale tick a fresh recovery lease.
    HANDLED_TICK_US.store(sent_us, Ordering::Release);
    PENDING.store(false, Ordering::Release);
    let latency_us = monotonic_us().saturating_sub(sent_us);
    if latency_us >= 150_000 {
        crate::runtime::log_info(&format!(
            "[nex][probe] ui_blocked_ms={}",
            latency_us / 1_000
        ));
    }
}

/// `DWMWA_CLOAKED` for a window: non-zero means Windows is not compositing it,
/// which would explain a cold first frame on reveal.
pub(crate) fn cloaked(hwnd: *mut core::ffi::c_void) -> u32 {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};

    let mut value: u32 = 0;
    let rc = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut value as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    if rc == 0 { value } else { u32::MAX }
}

pub(crate) fn phase<T>(name: &'static str, body: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let outcome = body();
    let elapsed_us = started.elapsed().as_micros() as u64;
    // The same 150 ms threshold as the watchdog: below it, a call is part of a
    // healthy loop and there is nothing to attribute.
    if elapsed_us >= 150_000 {
        crate::runtime::log_info(&format!(
            "[nex][probe] phase='{name}' took {}ms",
            elapsed_us / 1_000
        ));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_loop_has_only_one_pending_tick_and_cannot_renew_recovery() {
        let pending = AtomicBool::new(false);
        let sent = reserve(&pending).unwrap();
        assert!(reserve(&pending).is_none());
        assert!(!recent(0, sent));
        assert!(recent(sent, sent));
        assert!(!recent(sent, sent + RECOVERY_TTL.as_micros() as u64));
        pending.store(false, Ordering::Release);
        assert!(reserve(&pending).is_some());
    }

    #[test]
    fn parked_dock_reduces_wakeups_inside_recovery_deadline() {
        assert_eq!(interval(true), Duration::from_millis(50));
        assert_eq!(interval(false), interval(true) * 10);
        assert!(interval(false) * 10 <= RECOVERY_TTL);
    }
}
