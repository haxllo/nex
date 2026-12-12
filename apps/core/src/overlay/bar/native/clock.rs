//! The strip reads the user's local clock on the AppBar worker, independently
//! of whether a popup is open or a browser is installed.
use super::Clock;
use std::{
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::SYSTEMTIME,
    Globalization::{DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS},
    System::SystemInformation::GetLocalTime,
};

pub(super) fn label(buf: &[u16], n: i32) -> Option<String> {
    let used = buf.get(..usize::try_from(n).ok()?)?.strip_suffix(&[0])?;
    (!used.is_empty()).then(|| String::from_utf16_lossy(used))
}

pub(super) fn sample(at: &SYSTEMTIME) -> Clock {
    // Null locale/format uses the user's Windows regional settings, including
    // their calendar and 12/24-hour override. Both labels use the SAME sample.
    let mut date = [0u16; 128];
    let mut time = [0u16; 64];
    unsafe {
        let d = GetDateFormatEx(
            ptr::null(),
            DATE_SHORTDATE,
            at,
            ptr::null(),
            date.as_mut_ptr(),
            date.len() as i32,
            ptr::null(),
        );
        let t = GetTimeFormatEx(
            ptr::null(),
            TIME_NOSECONDS,
            at,
            ptr::null(),
            time.as_mut_ptr(),
            time.len() as i32,
        );
        Clock {
            date: label(&date, d).unwrap_or_default(),
            time: label(&time, t).unwrap_or_else(|| format!("{:02}:{:02}", at.wHour, at.wMinute)),
        }
    }
}

fn next_minute(second: u16, millis: u16) -> Duration {
    Duration::from_millis(60_000 - (u64::from(second.min(59)) * 1000 + u64::from(millis.min(999))))
}

pub(super) fn read(now: Instant) -> (Clock, Instant) {
    let mut at = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut at) };
    (sample(&at), now + next_minute(at.wSecond, at.wMilliseconds))
}

#[cfg(test)]
mod gpui_clock_tests {
    use super::*;
    #[test]
    fn native_strip_clock_does_not_need_a_page_or_a_webview_timer() {
        let at = SYSTEMTIME {
            wYear: 2024,
            wMonth: 2,
            wDay: 29,
            wHour: 23,
            wMinute: 59,
            ..Default::default()
        };
        let late = sample(&at);
        let early = sample(&SYSTEMTIME {
            wHour: 11,
            wMinute: 12,
            ..at
        });
        assert!(!late.date.is_empty() && !late.time.is_empty());
        assert_eq!(early.date, late.date);
        assert_ne!(early.time, late.time);
    }
    #[test]
    fn refresh_at_local_minute_not_a_rolling_sixty_second_timer() {
        assert_eq!(next_minute(0, 0), Duration::from_secs(60));
        assert_eq!(next_minute(59, 999), Duration::from_millis(1));
        assert_eq!(next_minute(32, 605), Duration::from_millis(27395));
    }
}
