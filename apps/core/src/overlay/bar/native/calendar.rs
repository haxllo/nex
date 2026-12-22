//! Calendar host projection. Notification contents are plain display strings;
//! only this lease, never GPUI, holds the shell receipts.
use super::{
    Hit, clock,
    menu_model::{Choice, Panel, Row, shown},
};
use crate::status::notifications::{
    self,
    policy::{Feed, View},
};
use std::{ptr, time::Instant};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    Globalization::{
        CAL_GREGORIAN, DATE_YEARMONTH, GetDateFormatEx, GetLocaleInfoEx, LOCALE_ICALENDARTYPE,
        LOCALE_IFIRSTDAYOFWEEK, LOCALE_IREADINGLAYOUT, LOCALE_SSHORTESTDAYNAME1,
    },
    System::{
        SystemInformation::GetLocalTime,
        Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
    },
};
#[path = "calendar_grid.rs"]
mod grid;
pub(super) use grid::Calendar;
use grid::{Date, Month};
fn date(at: SYSTEMTIME) -> Date {
    Date {
        month: Month {
            year: i32::from(at.wYear),
            number: at.wMonth,
        },
        day: at.wDay,
    }
}
pub(super) fn today() -> Date {
    let mut now = SYSTEMTIME::default();
    unsafe {
        GetLocalTime(&mut now);
    }
    date(now)
}

fn locale(key: u32) -> Option<String> {
    let mut buf = [0u16; 64];
    let n = unsafe { GetLocaleInfoEx(ptr::null(), key, buf.as_mut_ptr(), buf.len() as _) };
    clock::label(&buf, n)
}

pub(super) struct Labels {
    pub first: usize,
    pub rtl: bool,
    pub weekdays: [String; 7],
    pub title: String,
}
pub(super) fn labels(cal: Calendar) -> Labels {
    let first = locale(LOCALE_IFIRSTDAYOFWEEK)
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&v| v < 7)
        .unwrap_or(6);
    let weekdays = std::array::from_fn(|i| {
        let index = (first + i) % 7;
        locale(LOCALE_SSHORTESTDAYNAME1 + index as u32)
            .unwrap_or_else(|| ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"][index].into())
    });
    let at = SYSTEMTIME {
        wYear: cal.month.year as u16,
        wMonth: cal.month.number,
        wDay: 1,
        ..Default::default()
    };
    // Never label the Gregorian cells as a different calendar system.
    let title = if locale(LOCALE_ICALENDARTYPE).and_then(|s| s.parse().ok()) == Some(CAL_GREGORIAN)
    {
        let mut buf = [0u16; 128];
        let n = unsafe {
            GetDateFormatEx(
                ptr::null(),
                DATE_YEARMONTH,
                &at,
                ptr::null(),
                buf.as_mut_ptr(),
                buf.len() as _,
                ptr::null(),
            )
        };
        clock::label(&buf, n)
    } else {
        None
    };
    Labels {
        first,
        rtl: locale(LOCALE_IREADINGLAYOUT).as_deref() == Some("1"),
        weekdays,
        title: title.unwrap_or_else(|| format!("{:04}-{:02}", at.wYear, at.wMonth)),
    }
}
fn timestamp(ticks: i64, day: Date) -> String {
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTimeEx(ptr::null(), &utc, &mut local) == 0
        {
            return String::new();
        }
    }
    let stamp = clock::sample(&local);
    if date(local) == day {
        stamp.time
    } else {
        stamp.date
    }
}

#[derive(Default)]
pub(super) struct Subscription {
    feed: Feed,
    displayed: View,
    date: Option<Date>,
}
impl Subscription {
    pub(super) fn refresh(&mut self) -> Option<Panel> {
        self.feed.poll(Instant::now(), notifications::submit);
        if self.displayed == self.feed.view && self.date == Some(today()) {
            return None;
        }
        Some(panel(&self.feed.view))
    }
    pub(super) fn published(&mut self) {
        self.displayed = self.feed.view.clone();
        self.date = Some(today());
    }
    pub(super) fn remove(&mut self, action: Choice) {
        if self.feed.view != self.displayed {
            return;
        }
        let View::Ready(items) = &self.displayed else {
            return;
        };
        let batch = match action {
            Choice::Dismiss(slot) => items.get(usize::from(slot)).cloned().into_iter().collect(),
            Choice::ClearShown => items.clone(),
            _ => return,
        };
        self.feed
            .dismiss(batch, Instant::now(), notifications::submit)
    }
}
pub(super) fn panel(view: &View) -> Panel {
    let mut rows = vec![Row::new(
        "Date & time settings",
        "",
        Some(Choice::DateTimeSettings),
    )];
    rows.push(Row::new(
        "Notification settings",
        "",
        Some(Choice::Windows(Hit::Clock)),
    ));
    if let View::Ready(items) = view
        && !items.is_empty()
    {
        rows.push(Row {
            separator: true,
            ..Row::new(format!("Notifications ({})", items.len()), "", Some(Choice::ClearShown))
        });
    } else {
        rows.push(Row { separator: true, ..Row::heading("Notifications") });
    }
    match view {
        View::Checking => rows.push(Row::new("Checking access…", "", None)),
        View::Unavailable => {
            rows.push(Row::new("Notifications unavailable", "", None));
            rows.push(Row::new("Check notification access", "", Some(Choice::NotificationAccess)));
        }
        View::Ready(items) if items.is_empty() => rows.push(Row::new("No notifications", "", None)),
        View::Ready(items) => {
            let day = today();
            for (i, item) in items.iter().enumerate() {
                let mut row = Row::new(
                    shown(&item.title),
                    shown(&item.body),
                    Some(Choice::Dismiss(i as u8)),
                );
                let app = shown(&item.app);
                let stamp = timestamp(item.ticks, day);
                row.meta = Some(
                    [
                        if app.trim().is_empty() {
                            "Notification".into()
                        } else {
                            app
                        },
                        stamp,
                    ]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                );
                rows.push(row);
            }
        }
    }
    Panel {
        title: "Calendar",
        badge: "",
        rows,
    }
}

#[cfg(test)]
mod gpui_native_calendar_tests {
    use super::*;
    #[test]
    fn windows_labels_and_fixed_settings_routes_work_without_notifications() {
        let labels = labels(Calendar::new(today()));
        assert!(labels.first < 7 && !labels.title.is_empty());
        assert!(labels.weekdays.iter().all(|name| !name.is_empty()));
        for view in [View::Checking, View::Unavailable, View::Ready(Vec::new())] {
            let state = panel(&view);
            let choices: Vec<_> = state.rows.iter().filter_map(|r| r.choice).collect();
            let mut expected = vec![Choice::DateTimeSettings, Choice::Windows(Hit::Clock)];
            if matches!(view, View::Unavailable) {
                expected.push(Choice::NotificationAccess);
            }
            assert_eq!(choices, expected);
        }
    }
    #[test]
    fn only_slots_and_display_text_reach_the_popup_not_shell_ids_or_receipts() {
        let n = crate::status::NotificationEntry {
            id: 783463,
            ticks: 133_000_000_000_000_123,
            created: 1_655_526_400,
            app: "Example".into(),
            app_id: "fixture.package".into(),
            title: "private notification".into(),
            body: "a".repeat(512),
        };
        let state = panel(&View::Ready(vec![n]));
        let row = state.rows.last().unwrap();
        assert_eq!(row.choice, Some(Choice::Dismiss(0)));
        assert_eq!(row.detail.len(), 180);
        assert_eq!(state.rows[2].choice, Some(Choice::ClearShown));
        assert!(!format!("{state:?}").contains("private notification"));
        for row in &state.rows {
            for s in [
                &row.label,
                &row.detail,
                row.meta.as_ref().unwrap_or(&row.label),
            ] {
                assert!(!s.contains("783463") && !s.contains("fixture.package"));
            }
        }
    }
}
