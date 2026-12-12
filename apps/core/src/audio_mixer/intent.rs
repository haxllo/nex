//! Explicit controls have explicit effects. A level change has no reason to
//! read or write mute, including if the OS refuses the requested level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Level(u8),
    Mute { was: bool },
}
pub(super) trait Volume {
    fn muted(&self) -> Result<bool, String>;
    fn set_mute(&self, on: bool) -> Result<(), String>;
    fn set_level(&self, percent: u8) -> Result<(), String>;
}
pub(super) fn apply(volume: &impl Volume, change: Change) -> Result<(), String> {
    match change {
        Change::Level(n) if n <= 100 => volume.set_level(n),
        Change::Level(_) => Err("invalid audio level".into()),
        Change::Mute { was } if volume.muted()? == was => volume.set_mute(!was),
        Change::Mute { .. } => Err("mute state has changed".into()),
    }
}
#[cfg(test)]
mod gpui_audio_intent_tests {
    use super::*;
    use std::cell::Cell;
    struct Fixture {
        level: Cell<u8>,
        mute: Cell<bool>,
        mute_reads: Cell<usize>,
        allow: bool,
    }
    impl Volume for Fixture {
        fn muted(&self) -> Result<bool, String> {
            self.mute_reads.set(self.mute_reads.get() + 1);
            Ok(self.mute.get())
        }
        fn set_mute(&self, on: bool) -> Result<(), String> {
            self.mute.set(on);
            Ok(())
        }
        fn set_level(&self, n: u8) -> Result<(), String> {
            if !self.allow {
                return Err("fixture refusal".into());
            }
            self.level.set(n);
            Ok(())
        }
    }
    #[test]
    fn successful_or_failed_levels_never_unmute_a_muted_app_or_mic() {
        for allow in [true, false] {
            let v = Fixture {
                level: Cell::new(25),
                mute: Cell::new(true),
                mute_reads: Cell::new(0),
                allow,
            };
            assert_eq!(apply(&v, Change::Level(42)).is_ok(), allow);
            assert!(v.mute.get());
            assert_eq!(v.mute_reads.get(), 0);
            assert_eq!(v.level.get(), if allow { 42 } else { 25 });
            assert!(apply(&v, Change::Mute { was: false }).is_err());
            assert!(v.mute.get());
            apply(&v, Change::Mute { was: true }).unwrap();
            assert!(!v.mute.get());
        }
    }
}
