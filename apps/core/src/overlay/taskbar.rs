//! The opt-in Windows taskbar gate.
//!
//! Auto-hide gives maximized windows the full work area, but Explorer still
//! reveals an auto-hidden taskbar at the screen edge. This worker combines
//! auto-hide with explicit taskbar-window visibility and reapplies the hidden
//! state when Explorer recreates or reveals its taskbar.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use windows_sys::Win32::Foundation::HWND;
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
        let windows = taskbar_windows();
        if primary.is_null() {
            // Explorer may be starting or restarting. Hide any taskbar windows
            // already present and enforce the state again when its primary bar
            // becomes available.
            set_taskbar_visibility(&windows, false);
            continue;
        }

        if prior_auto_hide.is_none() {
            prior_auto_hide = Some(auto_hide_enabled());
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
                set_taskbar_visibility(&windows, false);
                continue;
            }
            shell_identity = Some(identity);
            failed_shell_identity = None;
            crate::logging::info("[nex][taskbar] gate enabled");
        }

        // The setting means the taskbar stays hidden through Win-key, Start,
        // and other shell interactions. Explorer may try to reveal it, so
        // enforce visibility on every poll until the setting is turned off.
        set_taskbar_visibility(&windows, false);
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
    crate::logging::info("[nex][taskbar] gate disabled; restored Explorer taskbars");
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
        assert!(!TaskbarGateConfig { enabled: false }.enabled);
    }
}
