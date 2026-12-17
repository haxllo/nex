//! Only the Settings editor listens here. Other windows have their own queues.
use std::sync::OnceLock;

type Signal = (async_channel::Sender<()>, async_channel::Receiver<()>);
static POLICY: OnceLock<Signal> = OnceLock::new();

pub(in crate::overlay) fn invalidate_material() {
    if let Some((tx, _)) = POLICY.get() {
        let _ = tx.try_send(());
    }
}

// There is at most one editor. The callback on the host thread only coalesces
// broadcasts; the editor re-reads current policy, never a queued old value.
pub(super) fn changes() -> async_channel::Receiver<()> {
    POLICY.get_or_init(|| async_channel::bounded(1)).1.clone()
}
