//! The common sampler is intrinsically read-only unless it is handed an
//! already authorized target-bound commit. Confirm a set by reading back;
//! displays may quantize or refuse levels.
pub(super) trait Device {
    fn read(&self) -> Option<u8>;
    fn write(&self, value: u8) -> bool;
}
pub(super) fn cycle<D: Device>(device: &mut Option<D>, commit: Option<u8>) -> (Option<u8>, bool) {
    let Some(d) = device.as_ref() else {
        return (None, false);
    };
    if let Some(value) = commit
        && !d.write(value)
    {
        *device = None;
        return (None, true);
    }
    let level = d.read();
    if level.is_none() {
        *device = None;
    }
    (level, false)
}
#[cfg(test)]
mod gpui_monitor_readonly_tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    struct Fixture {
        writes: Rc<Cell<usize>>,
        reading: u8,
        allow: bool,
    }
    impl Device for Fixture {
        fn read(&self) -> Option<u8> {
            Some(self.reading)
        }
        fn write(&self, _: u8) -> bool {
            self.writes.set(self.writes.get() + 1);
            self.allow
        }
    }
    #[test]
    fn periodic_reads_issue_no_set_and_explicit_commit_reports_actual_value() {
        let writes = Rc::new(Cell::new(0));
        let mut d = Some(Fixture {
            writes: writes.clone(),
            reading: 37,
            allow: true,
        });
        for _ in 0..100 {
            assert_eq!(cycle(&mut d, None), (Some(37), false));
        }
        assert_eq!(writes.get(), 0);
        assert_eq!(cycle(&mut d, Some(40)), (Some(37), false));
        assert_eq!(writes.get(), 1);
    }
    #[test]
    fn refusal_revokes_device_and_queued_requests_cannot_write_it_again() {
        let writes = Rc::new(Cell::new(0));
        let mut d = Some(Fixture {
            writes: writes.clone(),
            reading: 10,
            allow: false,
        });
        assert_eq!(cycle(&mut d, Some(50)), (None, true));
        assert!(d.is_none());
        assert_eq!(cycle(&mut d, Some(80)), (None, false));
        assert_eq!(writes.get(), 1);
    }
}
