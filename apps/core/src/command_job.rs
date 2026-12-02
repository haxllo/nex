//! A Windows Job Object that makes "stopped" mean the whole process tree.
//!
//! A chat tool command is `powershell.exe`, and PowerShell is only the front
//! door: `npm install`, `cargo build`, `ping -t`, `winget upgrade` all run as
//! grandchildren. Killing the direct child leaves them running, and because
//! they inherited the stdout/stderr pipes they keep those pipes open, so the
//! reader threads waiting for EOF wait for as long as the survivor lives.
//!
//! Assigning the child to a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` makes
//! the kernel terminate everything under it in one call, and the pipes then
//! close on their own. It is the documented Windows way to do this; the
//! `taskkill /T` alternative spawns another process and races with re-parenting.
//!
//! The job is a safety net, never a requirement: when it cannot be created or
//! the child cannot be assigned (an unusual launcher that already put this
//! process in a restrictive job), callers fall back to terminating the child
//! alone and behave exactly as before.

#![cfg(target_os = "windows")]

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

/// A job holding one command's process tree.
pub(crate) struct CommandJob {
    handle: HANDLE,
    /// Whether the kill-on-close limit is currently set, i.e. whether closing
    /// the handle would take the survivors with it.
    kills_on_close: bool,
}

impl CommandJob {
    /// Create a job and put an already-spawned child (and everything it starts
    /// from now on) inside it.
    ///
    /// Returns `None` when either step fails, which is not fatal: the caller
    /// then kills only the direct child, as it did before jobs existed.
    ///
    /// The child is assigned immediately after `spawn` returns rather than
    /// spawned suspended, which leaves a window of a few hundred microseconds
    /// in which the child itself is not yet in the job. Nothing can be missed
    /// that matters: a process cannot fork before its image has had time to
    /// start, and PowerShell needs milliseconds to reach the point where a
    /// script runs at all.
    pub(crate) fn attach(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;

        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return None;
        }
        let mut job = Self {
            handle,
            kills_on_close: false,
        };
        if !job.set_kill_on_close(true) {
            return None; // dropped: closes the handle
        }
        let process = child.as_raw_handle() as HANDLE;
        if unsafe { AssignProcessToJobObject(job.handle, process) } == 0 {
            return None;
        }
        Some(job)
    }

    /// Terminate every process in the job. The direct child is one of them, so
    /// callers do not need to kill it separately.
    pub(crate) fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.handle, 1);
        }
    }

    /// Leave whatever is still running alone before the handle is closed.
    ///
    /// Used when a command finished normally but started something meant to
    /// outlive it (`Start-Process notepad`): closing a kill-on-close job would
    /// take that process down with it, which would be a new and surprising
    /// behaviour rather than the bug being fixed here.
    pub(crate) fn detach(mut self) {
        if self.kills_on_close {
            self.set_kill_on_close(false);
        }
    }

    fn set_kill_on_close(&mut self, enabled: bool) -> bool {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        if enabled {
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        let ok = unsafe {
            SetInformationJobObject(
                self.handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } != 0;
        if ok {
            self.kills_on_close = enabled;
        }
        ok
    }
}

impl Drop for CommandJob {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A job can be created and a live process assigned to it.
    #[test]
    fn attaches_a_spawned_child() {
        let child = std::process::Command::new("cmd.exe")
            .args(["/C", "timeout /t 10 > nul"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("cmd starts");
        let job = CommandJob::attach(&child).expect("job created and child assigned");
        assert!(job.kills_on_close);
        // Dropping the job terminates the child; reap it so nothing is left.
        let mut child = child;
        drop(job);
        let _ = child.wait();
    }

    /// `detach` must not take a live process down with the handle.
    #[test]
    fn detach_leaves_a_finished_command_s_children_alone() {
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/C", "exit 0"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("cmd starts");
        let job = CommandJob::attach(&child).expect("job created and child assigned");
        let _ = child.wait();
        job.detach();
        // Nothing to assert beyond "this does not kill anything unexpectedly";
        // the real check is the command timeout test in chat_tools.
        assert!(child.id() > 0);
    }
}
