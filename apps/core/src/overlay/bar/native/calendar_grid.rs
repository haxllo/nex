//! Civil Gregorian dates, independent of DST, UTC offset and clock time.
//! The weekday convention matches Windows: 0 = Monday, 6 = Sunday.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Month {
    pub year: i32,
    pub number: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Date {
    pub month: Month,
    pub day: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub number: u16,
    pub current: bool,
    pub today: bool,
}
impl Month {
    fn days(self) -> u16 {
        match self.number {
            2 if self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    fn first(self) -> usize {
        // 1 January 1 was a Monday. Count complete years, then complete months.
        let y = self.year - 1;
        let mut elapsed = y * 365 + y / 4 - y / 100 + y / 400;
        for number in 1..self.number {
            elapsed += i32::from(Self { number, ..self }.days());
        }
        elapsed.rem_euclid(7) as usize
    }

    fn shift(self, delta: i32) -> Self {
        let m = i32::from(self.number) - 1 + delta;
        Self {
            year: self.year + m.div_euclid(12),
            number: (1 + m.rem_euclid(12)) as u16,
        }
    }

    pub(crate) fn navigate(self, delta: i32) -> Self {
        let candidate = self.shift(delta);
        if (1601..=9999).contains(&candidate.year) {
            candidate
        } else {
            self
        }
    }

    pub(crate) fn cells(self, first_day: usize, today: Date) -> [Cell; 42] {
        let offset = (self.first() + 7 - first_day % 7) % 7;
        let days = self.days();
        let prev = self.shift(-1).days();
        std::array::from_fn(|i| {
            let n = i as i32 + 1 - offset as i32;
            let current = (1..=i32::from(days)).contains(&n);
            let number = if n <= 0 {
                i32::from(prev) + n
            } else if !current {
                n - i32::from(days)
            } else {
                n
            } as u16;
            Cell {
                number,
                current,
                today: current && self == today.month && number == today.day,
            }
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Calendar {
    pub today: Date,
    pub month: Month,
}
impl Calendar {
    pub(crate) fn new(today: Date) -> Self {
        Self {
            today,
            month: today.month,
        }
    }
    pub(crate) fn refresh(&mut self, now: Date) {
        if self.month == self.today.month {
            self.month = now.month;
        }
        self.today = now;
    }
    pub(crate) fn change(&mut self, direction: i32) {
        self.month = if direction == 0 {
            self.today.month
        } else {
            self.month.navigate(direction)
        };
    }
}

#[cfg(test)]
mod gpui_calendar_grid_tests {
    use super::*;
    fn date(year: i32, number: u16, day: u16) -> Date {
        Date {
            month: Month { year, number },
            day,
        }
    }
    #[test]
    fn local_first_weekday_and_adjacent_days_share_six_fixed_rows() {
        let d = date(2024, 2, 29);
        let monday = d.month.cells(0, d);
        let sunday = d.month.cells(6, d);
        assert_eq!(
            (monday[0].number, monday[3].number, sunday[4].number),
            (29, 1, 1)
        );
        assert!(monday[31].today && !monday[0].today);
        assert_eq!(monday[41].number, 10);
        assert_eq!(
            d.month
                .shift(1)
                .cells(0, d)
                .iter()
                .filter(|x| x.today)
                .count(),
            0
        );
    }
    #[test]
    fn century_rules_and_year_boundaries() {
        for (year, length) in [(1900, 28), (2000, 29), (2100, 28)] {
            let d = date(year, 2, 1);
            for first in 0..7 {
                let cells = d.month.cells(first, d);
                assert_eq!(cells.iter().filter(|c| c.current).count(), length);
                assert_eq!(cells.iter().filter(|c| c.today).count(), 1);
            }
        }
        assert_eq!(date(2025, 1, 1).month.navigate(-1), date(2024, 12, 1).month);
        assert_eq!(date(1601, 1, 1).month.navigate(-1).year, 1601);
        assert_eq!(date(9999, 12, 1).month.navigate(1).year, 9999);
    }
    #[test]
    fn midnight_follows_today_but_not_a_browsed_month() {
        let mut cal = Calendar::new(date(2024, 12, 31));
        cal.refresh(date(2025, 1, 1));
        assert_eq!(cal.month, cal.today.month);
        cal.change(-1);
        cal.refresh(date(2025, 1, 2));
        assert_eq!(cal.month, date(2024, 12, 1).month);
        cal.change(0);
        assert!(
            cal.month
                .cells(0, cal.today)
                .iter()
                .any(|c| c.today && c.number == 2)
        );
    }
}
