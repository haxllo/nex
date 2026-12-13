//! The opt-in Windows taskbar gate.
//!
//! Auto-hide gives maximized windows the full work area, but Explorer still
//! reveals an auto-hidden taskbar at the screen edge. This worker combines
//! auto-hide with explicit taskbar-window visibility and reapplies the hidden
//! state when Explorer recreates or reveals its taskbar.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

mod lease_protocol;
mod lease_worker;
mod ownership;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::{
    ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetWindowThreadProcessId, IsWindowVisible, SW_HIDE,
    SW_SHOWNOACTIVATE, ShowWindow,
};

const POLL_INTERVAL: Duration = Duration::from_millis(40);

/// The part of the runtime configuration consumed by the taskbar worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarGateConfig {
    pub enabled: bool,
}

/// Start the worker and return its configuration channel.
///
/// Dropping every sender is an orderly shutdown signal: the worker restores
/// Explorer before it exits. Thread creation errors are returned so the
/// runtime can report when the setting is saved but no worker owns it.
pub fn spawn(
    guard: super::shell_surface::recovery::Guard,
) -> std::io::Result<(Sender<TaskbarGateConfig>, std::thread::JoinHandle<()>)> {
    // Never arm from a startup setting or a top-bar heartbeat. The lazy,
    // independent worker only receives a lease from an interactive dock.
    let (tx, rx) = channel();
    let join = std::thread::Builder::new()
        .name("nex-taskbar-gate".into())
        .spawn(move || lease_worker::forward(rx, guard))?;
    Ok((tx, join))
}

// Only this worker ever mutates Explorer. For dock replacement it runs in a
// separate non-elevated process so UI process death closes the control pipe.
pub(crate) use lease_worker::serve as serve_lease;
fn run(rx: Receiver<TaskbarGateConfig>) {
    let mut config = TaskbarGateConfig { enabled: false };
    // A just-exited UI may still have a worker restoring its shell. Never
    // restore somebody else's marker or let two Nex processes fight Explorer.
    let Some(_owner) = lease_worker::ShellOwner::acquire() else {
        return;
    };
    let mut ownership = ownership::Ownership::new(read_marker());
    let mut shell = Explorer;
    let mut renewed = None;
    let mut retry_after = Instant::now();

    loop {
        // Passive shells need no 25 Hz polling. Wake on configuration or EOF.
        let next = if config.enabled || ownership.pending() {
            rx.recv_timeout(POLL_INTERVAL)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(next) => {
                config = next;
                // Coalesce disable/enable bursts from an old queued frame.
                for latest in rx.try_iter() {
                    config = latest;
                }
                renewed = config.enabled.then(Instant::now);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                ownership.reconcile(&mut shell, false);
                return;
            }
        }
        // Auto-hide changes Explorer's work area globally. One dock cannot
        // replace a taskbar on every monitor; leave all monitors untouched (or
        // restore all at hot-plug) until per-monitor owners exist.
        if !super::shell_surface::recent_recovery(renewed, Instant::now()) {
            config.enabled = false;
        }
        let allowed = config.enabled && single_monitor();
        // A refused shell transition must not continually flip the user's
        // auto-hide setting. Releases (including topology changes) never wait.
        if (!allowed || Instant::now() >= retry_after) && !ownership.reconcile(&mut shell, allowed)
        {
            retry_after = Instant::now() + Duration::from_secs(2);
        }
    }
}

/// Read-only feedback for an open Settings page. Sending a lease is not
/// evidence that Explorer accepted the request.
pub(crate) fn primary_hidden() -> bool {
    let primary = current_primary_taskbar();
    !primary.is_null() && unsafe { IsWindowVisible(primary) == 0 }
}

pub(crate) fn single_monitor() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};
    unsafe { GetSystemMetrics(SM_CMONITORS) == 1 }
}

struct Explorer;
impl ownership::Shell for Explorer {
    type Identity = (isize, u32);
    fn primary(&mut self) -> Option<Self::Identity> {
        let hwnd = current_primary_taskbar();
        (!hwnd.is_null()).then(|| taskbar_identity(hwnd))
    }
    fn auto_hide(&self) -> bool {
        auto_hide_enabled()
    }
    fn set_auto_hide(&mut self, (hwnd, pid): Self::Identity, on: bool) -> bool {
        // Never use an HWND remembered across an Explorer restart.
        let current = current_primary_taskbar();
        !current.is_null() && taskbar_identity(current) == (hwnd, pid) && set_auto_hide(on, current)
    }
    fn visible(&mut self, show: bool) -> bool {
        let windows = taskbar_windows();
        if !show {
            // Also check the actual enumerated handles. A secondary taskbar may
            // have appeared *after* the monitor count at the start of this poll.
            let primary = current_primary_taskbar();
            if !ownership::sole_primary(single_monitor(), &windows, primary) {
                return false;
            }
        }
        set_taskbar_visibility(&windows, show)
    }
    fn save(&mut self, previous: bool) -> bool {
        save_marker(previous).is_ok()
    }
    fn forget(&mut self) {
        if let Some(path) = marker_path() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Where the gate remembers the auto-hide state it changed.
///
/// A crash cannot run `restore`, so the next launch finds this file and puts
/// Explorer back before doing anything else. Deleted on a clean restore.
fn marker_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA").map(|dir| {
        std::path::PathBuf::from(dir)
            .join("Nex")
            .join("taskbar-gate.state")
    })
}

fn save_marker(previous: bool) -> std::io::Result<()> {
    use std::io::Write;
    let path = marker_path().ok_or_else(|| std::io::Error::other("no recovery directory"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)?;
    if let Err(e) = f
        .write_all(if previous { b"autohide" } else { b"shown" })
        .and_then(|_| f.sync_all())
    {
        drop(f);
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

fn read_marker() -> Option<bool> {
    match std::fs::read_to_string(marker_path()?).ok()?.trim() {
        "autohide" => Some(true),
        "shown" => Some(false),
        _ => None, // Never guess the user's preference from corrupt data.
    }
}

fn auto_hide_enabled() -> bool {
    appbar_state() & ABS_AUTOHIDE as usize != 0
}

fn appbar_state() -> usize {
    let mut data = appbar_data(std::ptr::null_mut(), 0);
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) }
}

fn set_auto_hide(enabled: bool, primary: HWND) -> bool {
    if primary.is_null() {
        return false;
    }

    // Windows 7 and later keep the taskbar always-on-top. Preserve that state
    // while changing only the auto-hide bit.
    let always_on_top = appbar_state() & ABS_ALWAYSONTOP as usize;
    let state = always_on_top | if enabled { ABS_AUTOHIDE as usize } else { 0 };
    let mut data = appbar_data(primary, state as isize);
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
    auto_hide_enabled() == enabled
}

fn appbar_data(hwnd: HWND, state: isize) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        lParam: state,
        ..Default::default()
    }
}

fn current_primary_taskbar() -> HWND {
    let class = wide("Shell_TrayWnd");
    unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) }
}

fn taskbar_identity(primary: HWND) -> (isize, u32) {
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(primary, &mut process_id);
    }
    (primary as isize, process_id)
}

fn set_taskbar_visibility(windows: &[HWND], show: bool) -> bool {
    let mut success = !windows.is_empty();
    for &hwnd in windows {
        let is_visible = unsafe { IsWindowVisible(hwnd) } != 0;
        if show && !is_visible {
            unsafe {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        } else if !show && is_visible {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        success &= (unsafe { IsWindowVisible(hwnd) } != 0) == show;
    }
    success
}

fn taskbar_windows() -> Vec<HWND> {
    let primary_class = wide("Shell_TrayWnd");
    let secondary_class = wide("Shell_SecondaryTrayWnd");
    let mut windows = Vec::new();

    let primary = unsafe { FindWindowW(primary_class.as_ptr(), std::ptr::null()) };
    if !primary.is_null() {
        windows.push(primary);
    }

    let mut previous = std::ptr::null_mut();
    loop {
        let hwnd = unsafe {
            FindWindowExW(
                std::ptr::null_mut(),
                previous,
                secondary_class.as_ptr(),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            break;
        }
        windows.push(hwnd);
        previous = hwnd;
    }
    windows
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
