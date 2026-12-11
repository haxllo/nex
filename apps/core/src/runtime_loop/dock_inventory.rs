//! Single-flight window inventory. Shell queries belong on a worker, never in
//! the loop that receives launcher hotkeys. Only that loop publishes results.
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

pub(super) struct Inventory<T> {
    requests: SyncSender<u64>,
    results: Receiver<(u64, T)>,
    generation: u64,
    pending: bool,
}

impl<T: Send + 'static> Inventory<T> {
    pub(super) fn spawn(
        mut scan: impl FnMut() -> T + Send + 'static,
        mut ready: impl FnMut() -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        let (requests, jobs) = sync_channel(1);
        let (publish, results) = sync_channel(1);
        std::thread::Builder::new()
            .name("nex-dock-inventory".into())
            .spawn(move || {
                while let Ok(generation) = jobs.recv() {
                    if publish.send((generation, scan())).is_err() || !ready() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests,
            results,
            generation: 0,
            pending: false,
        })
    }

    /// Never wait for a running scan and never build a backlog of missed ticks.
    pub(super) fn request(&mut self) -> bool {
        if self.pending || self.requests.try_send(self.generation).is_err() {
            return false;
        }
        self.pending = true;
        true
    }

    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn take(&mut self) -> Option<T> {
        let (generation, result) = self.results.try_recv().ok()?;
        self.pending = false;
        (self.generation == generation).then_some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn slow_dock_scan_leaves_input_loop_free_and_discards_superseded_results() {
        let (entered, started) = sync_channel(1);
        let (release, hold) = sync_channel(1);
        let (signal, wake) = sync_channel(1);
        let mut worker = Inventory::spawn(
            move || {
                entered.send(()).unwrap();
                hold.recv().unwrap()
            },
            move || signal.send(()).is_ok(),
        )
        .unwrap();

        assert!(worker.request()); // Returns before the shell call even finishes.
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(worker.take().is_none());
        for _ in 0..10 {
            assert!(!worker.request());
        }
        worker.invalidate(); // User hid/disabled the dock during the blocked scan.
        assert!(!worker.request()); // Reopen: no second worker, no queued scans.
        release.send("stale").unwrap();
        wake.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(worker.take().is_none());
        assert!(worker.request());
        release.send("current").unwrap();
        wake.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(worker.take(), Some("current"));
    }
}
