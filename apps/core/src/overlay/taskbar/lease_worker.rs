//! A foreground-instance lifetime pipe. No server, elevation, installed task,
//! persisted IPC address or arbitrary commands. The only two bytes are renew
//! and release. A killed UI closes its write handle; a wedged UI stops renewing.
use super::{Explorer, TaskbarGateConfig, ownership::Ownership, read_marker, run};
use std::{
    io::Write,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::{
        Console::{GetStdHandle, STD_INPUT_HANDLE},
        Threading::{CREATE_NO_WINDOW, CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

pub(super) struct ShellOwner(HANDLE);
impl ShellOwner {
    pub(super) fn acquire() -> Option<Self> {
        let name = super::wide(r"Local\Nex.TaskbarLease.v1");
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if mutex.is_null() {
            return None;
        }
        match unsafe { WaitForSingleObject(mutex, 3000) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Some(Self(mutex)),
            _ => {
                unsafe {
                    CloseHandle(mutex);
                }
                None
            }
        }
    }
}
impl Drop for ShellOwner {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub(super) fn forward(
    rx: Receiver<TaskbarGateConfig>,
    guard: super::super::shell_surface::recovery::Guard,
) {
    let healthy = || {
        guard.access(std::time::Instant::now())
            == super::super::shell_surface::recovery::Access::Ready
            && super::super::probe::ui_responsive()
    };
    // Keeping the dock disabled costs no extra
    // process. An orphaned journal is the exception: recover it immediately.
    let initial = if read_marker().is_some() {
        false
    } else {
        loop {
            let Ok(config) = rx.recv() else { return };
            if config.enabled {
                break true;
            }
        }
    };
    let Ok(exe) = std::env::current_exe() else {
        recover_orphan();
        return;
    };
    let mut child = match Command::new(exe)
        .arg("--dock-taskbar-lease")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            crate::logging::warn(&format!("[nex][taskbar] replacement unavailable: {e}"));
            recover_orphan();
            return;
        }
    };
    if let Some(mut pipe) = child.stdin.take() {
        if initial && healthy() {
            let _ = pipe.write_all(&[1]);
        }
        // Detect a dead worker even if the option has been turned off.
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(config) => {
                    let on = config.enabled && healthy();
                    if pipe.write_all(&[u8::from(on)]).is_err() {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(pipe); // An orderly quit also waits for restoration before ending.
    }
    // Never hold normal UI shutdown hostage to an unresponsive shell call.
    // The pipe is closed; the independent owner can finish restoring when
    // Explorer responds. Don't kill it while it still owns the preference.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(40))
            }
            _ => return,
        }
    }
    // If this worker alone died while holding Explorer, the parent still has
    // the saved preference. Don't restart a failed owner in a hide/restore loop.
    recover_orphan();
}

fn recover_orphan() {
    if let Some(_owner) = ShellOwner::acquire() {
        Ownership::new(read_marker()).reconcile(&mut Explorer, false);
    }
}

pub(crate) fn serve() {
    // The public command line cannot acquire a lease merely by starting a
    // second Nex instance. This worker expects an inherited pipe, not a TTY.
    if unsafe { GetFileType(GetStdHandle(STD_INPUT_HANDLE)) } != FILE_TYPE_PIPE {
        return;
    }
    let (tx, rx) = channel();
    if std::thread::Builder::new()
        .name("nex-shell-lease-pipe".into())
        .spawn(move || {
            super::lease_protocol::read_commands(std::io::stdin().lock(), |enabled| {
                tx.send(TaskbarGateConfig { enabled }).is_ok()
            });
            // EOF, error and invalid input all drop the channel and restore Explorer.
        })
        .is_ok()
    {
        run(rx);
    }
}
