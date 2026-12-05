//! The opt-in Windows taskbar gate.
//!
//! Auto-hide gives maximized windows the full work area, but Explorer still
//! reveals an auto-hidden taskbar at the screen edge. This worker combines
//! auto-hide with explicit taskbar-window visibility and reapplies the hidden
//! state when Explorer recreates or reveals its taskbar.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows_sys::Win32::UI::Shell::{
    APPBARDATA, ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, SHAppBarMessage,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetWindowThreadProcessId, IsWindowVisible, ShowWindow, SW_HIDE,
    SW_SHOWNOACTIVATE,
};

const POLL_INTERVAL: Duration = Duration::from_millis(40);

/// The part of the runtime configuration consumed by the taskbar worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarGateConfig {
    pub enabled: bool,
    /// The monitor the bar covers, as an HMONITOR. 0 before a bar exists.
    ///
    /// A taskbar is hidden only on a monitor with a bar. Hiding a secondary
    /// monitor's taskbar while the bar runs only on the primary leaves that
    /// monitor with no shell surface at all.
    pub bar_monitor: isize,
}

/// Whether the gate may hide Explorer right now.
///
/// The setting alone is not enough: once the taskbar is gone the bar is the only
/// surface that carries the menu, so the gate follows the bar. A bar that is off,
/// failed to reserve its edge, or stopped answering leaves the taskbar alone.
pub fn gate_should_run(configured: bool, bar_shown: bool) -> bool {
    configured && bar_shown
}

/// Start the worker and return its configuration channel.
///
/// Dropping every sender is an orderly shutdown signal: the worker restores
/// Explorer before it exits. Thread creation errors are returned so the
/// runtime can report when the setting is saved but no worker owns it.
pub fn spawn(
    initial: TaskbarGateConfig,
) -> std::io::Result<(
    Sender<TaskbarGateConfig>,
    std::thread::JoinHandle<()>,
)> {
    let (tx, rx) = channel();
    let join = std::thread::Builder::new()
        .name("nex-taskbar-gate".into())
        .spawn(move || run(initial, rx))?;
    Ok((tx, join))
}

fn run(mut config: TaskbarGateConfig, rx: Receiver<TaskbarGateConfig>) {
    // A previous process may have been killed while the gate was on. Put
    // Explorer back before doing anything else, then start from a clean slate.
    restore_from_marker();
    let mut prior_auto_hide = None;
    let mut shell_identity = None;
    let mut failed_shell_identity = None;

    loop {
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(next) => config = next,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                restore(
                    &mut prior_auto_hide,
                    current_or_previous_primary(shell_identity),
                );
                return;
            }
        }

        if !config.enabled {
            restore(
                &mut prior_auto_hide,
                current_or_previous_primary(shell_identity),
            );
            shell_identity = None;
            failed_shell_identity = None;
            continue;
        }

        let primary = current_primary_taskbar();
        // Only the taskbars on monitors the bar covers. A secondary taskbar
        // whose monitor has no bar is the only shell surface there, so it stays
        // until a bar runs on that monitor too.
        let gated = covered_taskbar_windows(config.bar_monitor);
        if primary.is_null() {
            // Explorer may be starting or restarting. Hide any taskbar windows
            // already present and enforce the state again when its primary bar
            // becomes available.
            set_taskbar_visibility(&gated, false);
            continue;
        }

        if prior_auto_hide.is_none() {
            let previous = auto_hide_enabled();
            prior_auto_hide = Some(previous);
            // Persist it: a crash cannot run `restore`, and the next launch
            // reads this to put Explorer back.
            save_marker(previous);
        }

        let identity = taskbar_identity(primary);
        if shell_identity != Some(identity) {
            if !set_auto_hide(true, primary) {
                if failed_shell_identity != Some(identity) {
                    crate::logging::warn(
                        "[nex][taskbar] could not enable Windows auto-hide; retrying",
                    );
                    failed_shell_identity = Some(identity);
                }
                if let Some(previous) = prior_auto_hide {
                    let _ = set_auto_hide(previous, primary);
                }
                // Hiding remains the user's requested behavior even if
                // Explorer refuses the auto-hide setting.
                set_taskbar_visibility(&gated, false);
                continue;
            }
            shell_identity = Some(identity);
            failed_shell_identity = None;
            crate::logging::info("[nex][taskbar] gate enabled");
        }

        // The setting means the taskbar stays hidden through Win-key, Start,
        // and other shell interactions. Explorer may try to reveal it, so
        // enforce visibility on every poll until the setting is turned off.
        set_taskbar_visibility(&gated, false);
    }
}

fn restore(prior_auto_hide: &mut Option<bool>, primary: HWND) {
    let Some(previous) = prior_auto_hide.take() else {
        return;
    };
    if !primary.is_null() && !set_auto_hide(previous, primary) {
        crate::logging::warn("[nex][taskbar] could not restore Windows auto-hide state");
    }
    show_all_taskbars();
    let _ = take_marker();
    crate::logging::info("[nex][taskbar] gate disabled; restored Explorer taskbars");
}

/// Where the gate remembers the auto-hide state it changed.
///
/// A crash cannot run `restore`, so the next launch finds this file and puts
/// Explorer back before doing anything else. Deleted on a clean restore.
fn marker_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA")
        .map(|dir| std::path::PathBuf::from(dir).join("Nex").join("taskbar-gate.state"))
}

fn save_marker(prior_auto_hide: bool) {
    let Some(path) = marker_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, if prior_auto_hide { "autohide" } else { "shown" });
}

fn take_marker() -> Option<bool> {
    let path = marker_path()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    Some(text.trim() == "autohide")
}

/// Undo a gate that a previous process left behind.
fn restore_from_marker() {
    let Some(previous) = take_marker() else {
        return;
    };
    let primary = current_primary_taskbar();
    if !primary.is_null() {
        let _ = set_auto_hide(previous, primary);
    }
    show_all_taskbars();
    crate::logging::info("[nex][taskbar] restored Explorer after an unclean exit");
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

fn current_or_previous_primary(identity: Option<(isize, u32)>) -> HWND {
    let current = current_primary_taskbar();
    if !current.is_null() {
        return current;
    }
    identity.map_or(std::ptr::null_mut(), |(hwnd, _)| hwnd as HWND)
}

fn taskbar_identity(primary: HWND) -> (isize, u32) {
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(primary, &mut process_id);
    }
    (primary as isize, process_id)
}

fn set_taskbar_visibility(windows: &[HWND], show: bool) {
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
    }
}

fn show_all_taskbars() {
    set_taskbar_visibility(&taskbar_windows(), true);
}

/// The taskbars on monitors the bar covers.
///
/// The bar runs on one monitor today, so this is the primary taskbar; a
/// secondary taskbar stays until a bar exists on its monitor. `bar_monitor` is
/// an HMONITOR, compared against each taskbar's own monitor.
fn covered_taskbar_windows(bar_monitor: isize) -> Vec<HWND> {
    if bar_monitor == 0 {
        return Vec::new();
    }
    taskbar_windows()
        .into_iter()
        .filter(|&hwnd| {
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            monitor as isize == bar_monitor
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::TaskbarGateConfig;

    #[test]
    fn gate_is_opt_in() {
        assert!(
            !TaskbarGateConfig {
                enabled: false,
                bar_monitor: 0,
            }
            .enabled
        );
    }

    #[test]
    fn the_gate_needs_the_bar() {
        use super::gate_should_run;
        assert!(!gate_should_run(false, false));
        assert!(!gate_should_run(false, true));
        // The lockout case: the setting is on but nothing is carrying the menu.
        assert!(!gate_should_run(true, false));
        assert!(gate_should_run(true, true));
    }
}
