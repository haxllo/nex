//! The owner can run before the renderer. A shared launcher is never
//! replaced by a second application, even on startup failure or loss.
use async_channel::{Receiver, Sender};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Bridge<T> {
    sender: OnceLock<Sender<T>>,
    ready: AtomicBool,
}

impl<T> Bridge<T> {
    pub(super) const fn new() -> Self {
        Self {
            sender: OnceLock::new(),
            ready: AtomicBool::new(false),
        }
    }

    pub(super) fn shared_receiver(&self) -> Option<Receiver<T>> {
        let (tx, rx) = async_channel::bounded(1);
        self.sender.set(tx).ok().map(|()| rx)
    }

    pub(super) fn ready(&self) {
        self.ready.store(true, Ordering::Release);
    }

    pub(super) fn get(
        &self,
        shared: bool,
        start: impl FnOnce() -> Sender<T>,
    ) -> Option<&Sender<T>> {
        if !shared {
            self.sender.get_or_init(start);
        }
        self.sender
            .get()
            .filter(|tx| self.ready.load(Ordering::Acquire) && !tx.is_closed())
    }

    pub(super) fn shutdown(&self) {
        if let Some(tx) = self.sender.get() {
            tx.close();
        }
    }
}

#[cfg(test)]
mod gpui_bridge_tests {
    use super::*;

    #[test]
    fn standalone_is_lazy_waits_for_readiness_and_reuses_one_loop() {
        let bridge = Bridge::new();
        let (tx, rx) = async_channel::bounded(1);
        assert!(bridge.get(false, || tx).is_none());
        assert!(bridge.shared_receiver().is_none());
        bridge.ready();
        for i in 0..4 {
            let tx = bridge.get(false, || panic!("second loop")).unwrap();
            tx.try_send(i).unwrap();
            assert_eq!(rx.try_recv(), Ok(i));
        }
        bridge.shutdown();
        assert!(rx.is_closed());
        assert!(
            bridge
                .get(false, || panic!("restarted after quit"))
                .is_none()
        );
    }

    #[test]
    fn shared_never_starts_another_renderer_even_if_the_launcher_dies() {
        let bridge = Bridge::<u8>::new();
        let shared = || bridge.get(true, || panic!("unexpected dedicated application"));
        assert!(shared().is_none());
        let rx = bridge.shared_receiver().unwrap();
        assert!(shared().is_none());
        bridge.ready();
        shared().unwrap().try_send(1).unwrap();
        assert_eq!(rx.try_recv(), Ok(1));
        drop(rx);
        assert!(shared().is_none());
        assert!(bridge.shared_receiver().is_none());
    }

    #[test]
    fn quit_before_startup_cannot_publish_a_late_bridge() {
        let bridge = Bridge::<u8>::new();
        let (tx, rx) = async_channel::bounded(1);
        assert!(bridge.get(false, || tx).is_none());
        bridge.shutdown();
        bridge.ready();
        assert!(rx.is_closed());
        assert!(bridge.get(false, || panic!("must remain closed")).is_none());
    }
}
