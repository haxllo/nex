//! Finite, opt-in exercise of the real native event path in a test profile.
//! No global input, foreground-window inspection or hooks of our own.
use super::{OverlayEvent, log_info};
use crate::overlay::host::OVERLAY_VISIBLE;
use crossbeam_channel::Sender;
use std::{
    sync::atomic::Ordering,
    thread::sleep,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Once,
    Settings,
    Cycles,
}

fn parse(value: &str) -> Option<Mode> {
    match value {
        "1" | "true" => Some(Mode::Once),
        "settings" => Some(Mode::Settings),
        "cycles" => Some(Mode::Cycles),
        _ => None,
    }
}

pub(super) fn mode() -> Option<Mode> {
    parse(&std::env::var("NEX_TEST_SHOW").ok()?)
}

fn sample(phase: &str, completed: usize) {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{GetCurrentProcess, GetProcessHandleCount},
    };
    let mut handles = 0;
    let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
    mem.cb = size_of_val(&mem) as u32;
    unsafe {
        let process = GetCurrentProcess();
        if K32GetProcessMemoryInfo(process, (&raw mut mem).cast(), mem.cb) == 0
            || GetProcessHandleCount(process, &mut handles) == 0
        {
            log_info("[desktop-probe] counters unavailable");
            return;
        }
    }
    log_info(&format!(
        "[desktop-probe] phase={phase} completed={completed} private_kib={} working_set_kib={} handles={handles}",
        mem.PrivateUsage / 1024,
        mem.WorkingSetSize / 1024,
    ));
}

fn transition(tx: &Sender<OverlayEvent>, visible: bool) -> bool {
    if OVERLAY_VISIBLE.load(Ordering::Acquire) == visible {
        return false;
    }
    let event = if visible {
        OverlayEvent::ExternalShow
    } else {
        OverlayEvent::Escape
    };
    if tx.send(event).is_err() {
        return false;
    }
    let start = Instant::now();
    while OVERLAY_VISIBLE.load(Ordering::Acquire) != visible {
        if start.elapsed() >= Duration::from_secs(4) {
            return false;
        }
        sleep(Duration::from_millis(10));
    }
    sleep(Duration::from_millis(250));
    true
}

pub(super) fn run(mode: Mode, tx: Sender<OverlayEvent>) {
    sleep(Duration::from_secs(2));
    match mode {
        Mode::Once => {
            let _ = tx.send(OverlayEvent::hotkey(1));
        }
        Mode::Settings => {
            let _ = tx.send(OverlayEvent::OpenSettings);
        }
        Mode::Cycles => {
            sample("initial", 0);
            for i in 1..=24 {
                if !transition(&tx, true) || !transition(&tx, false) {
                    sample("interrupted", i - 1);
                    return;
                }
                if i % 4 == 0 {
                    sample("running", i);
                }
            }
            sleep(Duration::from_secs(8));
            sample("settled", 24);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_specific_test_launches_start_the_probe() {
        assert_eq!(parse("1"), Some(Mode::Once));
        assert_eq!(parse("true"), Some(Mode::Once));
        assert_eq!(parse("settings"), Some(Mode::Settings));
        assert_eq!(parse("cycles"), Some(Mode::Cycles));
        for other in ["", "0", "false", "cycle", "TRUE"] {
            assert_eq!(parse(other), None);
        }
    }
}
