//! Native Settings leases the existing shortcut recorder for one foreground
//! gesture. There is no new hook or input source. A lease has its own reply
//! channel, so a late key from an old window cannot modify a new draft.
use super::{OVERLAY_HWND, RECORDING_HOTKEY, RECORD_WIN_CHORD, register_raw_input_sink};
use std::sync::{Arc, Mutex, MutexGuard, atomic::Ordering};
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use crate::overlay::hotkey;

fn owns_foreground(owner: isize, foreground: isize) -> bool {
    owner != 0 && owner == foreground
}

static ACTIVE: Mutex<Option<Recording>> = Mutex::new(None);

pub(super) fn lock() -> MutexGuard<'static, Option<Recording>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct Recording {
    token: Arc<()>,
    owner: isize,
    reply: async_channel::Sender<String>,
}

impl Recording {
    pub(super) fn foreground(&self) -> bool {
        owns_foreground(self.owner, unsafe { GetForegroundWindow() as isize })
    }

    pub(super) fn finish(self, combo: String) {
        RECORDING_HOTKEY.store(false, Ordering::SeqCst);
        RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
        hotkey::finish_recording_press(super::recording_win_down(), hotkey::helper_owns_detection());
        hotkey::release_mask_for_press();
        if self.foreground() {
            let _ = self.reply.try_send(combo);
        }
        // On cancellation the sender closes. Never forward a late key to
        // another presenter, including the rollback WebView.
    }
}

pub(crate) struct Lease(Arc<()>);

impl Lease {
    pub(crate) fn start(owner: isize) -> Option<(Self, async_channel::Receiver<String>)> {
        let (reply, rx) = async_channel::bounded(1);
        let token = Arc::new(());
        let record = Recording { owner, token: token.clone(), reply };
        let sink = OVERLAY_HWND.load(Ordering::SeqCst);
        if !record.foreground() || sink == 0 || !register_raw_input_sink(sink as _) {
            return None;
        }
        let mut slot = lock();
        if slot.is_some() || RECORDING_HOTKEY.load(Ordering::SeqCst) || !record.foreground() {
            return None;
        }
        *slot = Some(record);
        RECORD_WIN_CHORD.store(false, Ordering::SeqCst);
        RECORDING_HOTKEY.store(true, Ordering::SeqCst);
        Some((Self(token), rx))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut slot = lock();
        if slot.as_ref().is_some_and(|active| Arc::ptr_eq(&active.token, &self.0))
            && let Some(active) = slot.take()
        {
            active.finish(String::new());
        }
    }
}

#[cfg(test)]
mod gpui_shortcut_focus_tests {
    use super::owns_foreground;

    #[test]
    fn focus_requires_the_same_live_window() {
        assert!(owns_foreground(2, 2));
        assert!(!owns_foreground(0, 0));
        assert!(!owns_foreground(2, 0));
        assert!(!owns_foreground(2, 3));
    }
}
