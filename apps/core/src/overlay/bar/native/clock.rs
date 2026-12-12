//! The strip reads the user's local clock on the AppBar worker, independently
//! of whether a popup is open or a browser is installed.
use super::Clock;
use std::{
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::SYSTEMTIME,
    Globalization::{
        DATE_SHORTDATE, GetDateFormatEx, GetLocaleInfoEx, GetTimeFormatEx, LOCALE_IDATE,
        TIME_NOSECONDS,
    },
    System::SystemInformation::GetLocalTime,
};
use windows_sys::core::w;

pub(super) fn label(buf: &[u16], n: i32) -> Option<String> {
    let used = buf.get(..usize::try_from(n).ok()?)?.strip_suffix(&[0])?;
    (!used.is_empty()).then(|| String::from_utf16_lossy(used))
}

// LOCALE_IDATE: 0 = MDY, 1 = DMY, 2 = YMD. Let Windows supply the
// localized weekday and month names, including grammatical month forms.
fn strip_picture(order: u16) -> *const u16 {
    if order == u16::from(b'1') {
        w!("ddd, d MMM")
    } else {
        w!("ddd, MMM d")
    }
}

// Older notification timestamps must keep the year. Only the strip
// abbreviates today's date; both dates still share local time formatting.
pub(super) fn sample(at: &SYSTEMTIME) -> Clock {
    format_sample(at, None)
}

fn format_sample(at: &SYSTEMTIME, strip_order: Option<u16>) -> Clock {
    let (flags, picture) = match strip_order {
        Some(order) => (0, strip_picture(order)),
        None => (DATE_SHORTDATE, ptr::null()),
    };
    let mut date = [0u16; 128];
    let mut time = [0u16; 64];
    unsafe {
        let d = GetDateFormatEx(
            ptr::null(),
            flags,
            at,
            picture,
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
    // Query on the minute, not on every paint. A missing order leaves
    // the zero-initialized buffer and falls back to month before day.
    let mut order = [0u16; 2];
    unsafe {
        GetLocaleInfoEx(
            ptr::null(),
            LOCALE_IDATE,
            order.as_mut_ptr(),
            order.len() as i32,
        )
    };
    (
        format_sample(&at, Some(order[0])),
        now + next_minute(at.wSecond, at.wMilliseconds),
    )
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
    fn strip_uses_short_weekday_and_month_names_in_regional_order() {
        let at = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 5,
            ..Default::default()
        };
        // Fix the language for these assertions, independently of the runner's locale.
        for (order, expected) in [
            (b'0', "Sat, Dec 5"),
            (b'1', "Sat, 5 Dec"),
            (b'2', "Sat, Dec 5"),
        ] {
            let mut buf = [0u16; 64];
            let n = unsafe {
                GetDateFormatEx(
                    w!("en-US"),
                    0,
                    &at,
                    strip_picture(order.into()),
                    buf.as_mut_ptr(),
                    buf.len() as i32,
                    ptr::null(),
                )
            };
            assert_eq!(label(&buf, n).as_deref(), Some(expected));
        }
        let strip = format_sample(&at, Some(b'1'.into()));
        assert!(!strip.date.is_empty());
        assert_eq!(strip.time, sample(&at).time);
    }
    #[test]
    fn refresh_at_local_minute_not_a_rolling_sixty_second_timer() {
        assert_eq!(next_minute(0, 0), Duration::from_secs(60));
        assert_eq!(next_minute(59, 999), Duration::from_millis(1));
        assert_eq!(next_minute(32, 605), Duration::from_millis(27395));
    }
}
