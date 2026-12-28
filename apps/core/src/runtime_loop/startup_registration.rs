//! Automatic login registration belongs to the actual UI owner. Explicit CLI
//! startup commands deliberately do not use this gate.
use std::ffi::OsStr;

pub(super) const SKIP_ENV: &str = "NEX_SKIP_STARTUP_SYNC";

/// Keep the winning guard alive across the sync and return it to the UI loop.
/// The callback contains *all* registry interaction, including legacy cleanup.
/// A failed/lost claim must not enable, disable or repair any startup value.
pub(super) fn sync_for_owner<G, E>(
    claim: Result<Option<G>, E>,
    skip: Option<&OsStr>,
    sync: impl FnOnce(),
) -> Result<Option<G>, E> {
    let guard = claim?;
    if guard.is_some() && skip != Some(OsStr::new("1")) {
        sync();
    }
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn losing_or_failing_to_acquire_the_singleton_never_touches_the_writer() {
        for opt_out in [None, Some(OsStr::new("1"))] {
            for claim in [Ok(None::<()>), Err("cannot create mutex")] {
                assert_eq!(
                    sync_for_owner(claim, opt_out, || panic!("registry write")),
                    claim
                );
            }
        }
    }

    #[test]
    fn foreground_test_owner_preserves_existing_registration_even_if_config_says_disable() {
        // Fake Run and StartupApproved values; no Windows registry calls.
        for enabled in [false, true] {
            let mut registration = (Some("installed exe"), true);
            let guard = sync_for_owner(Ok::<_, ()>(Some(42)), Some(OsStr::new("1")), || {
                registration = (enabled.then_some("test exe"), enabled);
            });
            assert_eq!(guard, Ok(Some(42)));
            assert_eq!(registration, (Some("installed exe"), true));
        }
    }

    #[test]
    fn normal_owner_syncs_once_with_guard_live_and_keeps_it_until_runtime_exit() {
        struct Guard<'a>(&'a Cell<bool>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        for opt_out in [None, Some(OsStr::new("0")), Some(OsStr::new(""))] {
            for enabled in [false, true] {
                let alive = Cell::new(true);
                let mut writes = Vec::new();
                let guard = sync_for_owner(Ok::<_, ()>(Some(Guard(&alive))), opt_out, || {
                    assert!(alive.get());
                    writes.push(enabled);
                })
                .unwrap()
                .unwrap();
                assert_eq!(writes, vec![enabled]);
                assert!(alive.get());
                drop(guard);
                assert!(!alive.get());
            }
        }
    }
}
