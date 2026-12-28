//! Change notification for the native launcher. The mutex still owns the only
//! typed snapshot. A signal is not a snapshot, an ordered event, or permission
//! to act on a stale row: the reader always takes the latest state under lock.
use std::{
    ops::{Deref, DerefMut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// The single GPUI entity interested in this host's snapshot. Publication is
/// intentionally frame-coalesced, so typing/indexing never queues full snapshots.
pub(crate) struct Changes(Arc<AtomicBool>);

impl Changes {
    /// Consume *before* taking the state lock. A writer racing that read may
    /// cause one redundant sync, but cannot clear a newer publication.
    pub(crate) fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

/// Lives inside the existing host mutex. No notifier is allocated for an
/// ordinary WebView launcher (including a feature-enabled build without GPUI).
pub(crate) struct Published<T> {
    value: T,
    dirty: Option<Arc<AtomicBool>>,
}

impl<T> From<T> for Published<T> {
    fn from(value: T) -> Self {
        Self { value, dirty: None }
    }
}

impl<T> Published<T> {
    pub(crate) fn observe(&mut self) -> Changes {
        // A new entity must read even if the host was populated before it was
        // constructed. Replacing an observer cannot consume the new one's bit.
        let dirty = Arc::new(AtomicBool::new(true));
        self.dirty = Some(dirty.clone());
        Changes(dirty)
    }
}

impl<T> Deref for Published<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Published<T> {
    fn deref_mut(&mut self) -> &mut T {
        // All mutable access passes here, including direct native/WebView
        // edits and resets. The enclosing mutex remains locked through the
        // write. Treating a no-op write as dirty is conservative and safe.
        if let Some(dirty) = &self.dirty {
            dirty.store(true, Ordering::Release);
        }
        &mut self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn gpui_typed_feed_coalesces_writes_and_read_only_frames_stay_clean() {
        let state = Mutex::new(Published::from(String::from("before first show")));
        let changes = state.lock().unwrap().observe();
        let read = || changes.take().then(|| state.lock().unwrap().to_string());
        assert_eq!(read().as_deref(), Some("before first show"));
        for _ in 0..60 {
            assert!(read().is_none());
        }
        state.lock().unwrap().clear();
        state.lock().unwrap().push_str("fresh query");
        assert_eq!(state.lock().unwrap().as_str(), "fresh query");
        assert_eq!(read().as_deref(), Some("fresh query"));
        assert!(read().is_none());
    }

    #[test]
    fn gpui_typed_feed_never_consumes_a_later_mutation_or_a_new_observers_snapshot() {
        let state = Mutex::new(Published::from(1));
        let old = state.lock().unwrap().observe();
        assert!(old.take());
        // Simulate a write after consumption but before the reader's lock.
        **state.lock().unwrap() = 2;
        assert_eq!(**state.lock().unwrap(), 2);
        assert!(old.take());
        let new = state.lock().unwrap().observe();
        assert!(!old.take());
        assert!(new.take());
        // Hide/reset/reopen can run between frames: only the final value wins.
        **state.lock().unwrap() = 0;
        **state.lock().unwrap() = 3;
        assert!(!old.take());
        assert!(new.take());
        assert_eq!(**state.lock().unwrap(), 3);
        assert!(!new.take());
    }
}
