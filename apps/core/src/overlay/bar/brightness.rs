//! One bounded mailbox per AppBar. All monitor I/O is off the message pump.
//! A read receipt belongs to the actual physical handle that produced it.
use crate::status::display::{Physical, Target};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Reading {
    pub token: u64,
    pub level: Option<u8>,
}
#[derive(Default)]
struct State {
    target: Option<Target>,
    epoch: u64,
    read: Reading,
    dirty: bool,
    sample: bool,
    write: Option<(u64, u8)>,
    stop: bool,
}
impl State {
    fn bind(&mut self, target: Option<Target>, force: bool) {
        if force || self.target != target {
            self.target = target;
            self.epoch = self.epoch.wrapping_add(1);
            self.read = Reading::default();
            self.dirty = true;
            self.write = None;
            self.sample = target.is_some();
        }
    }
    fn set(&mut self, token: u64, percent: u8) -> bool {
        if token == 0 || token != self.read.token || self.read.level.is_none() || percent > 100 {
            return false;
        }
        self.write = Some((token, percent));
        true
    }
}
pub(super) struct Worker {
    state: Arc<Mutex<State>>,
    wake: mpsc::SyncSender<()>,
    next: Instant,
    visible: bool,
}
impl Worker {
    pub(super) fn new() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let (tx, rx) = mpsc::sync_channel(1);
        let shared = state.clone();
        // Failure is a missing capability, never a reason to hide the AppBar.
        let _ = std::thread::Builder::new()
            .name("nex-display".into())
            .spawn(move || run(shared, rx));
        Self {
            state,
            wake: tx,
            next: Instant::now(),
            visible: false,
        }
    }
    pub(super) fn update(&mut self, hwnd: isize, shown: bool, force: bool) -> bool {
        let now = Instant::now();
        let probe = force || self.visible != shown || (shown && now >= self.next);
        self.visible = shown;
        let target = probe.then(|| shown.then(|| Target::for_window(hwnd)).flatten());
        let Ok(mut s) = self.state.lock() else {
            return false;
        };
        // Between polls all we do is consume the worker's changed bit. Fast
        // popup pointer/heartbeat ticks never query monitor information.
        if let Some(target) = target {
            s.bind(target, force);
            s.sample |= target.is_some();
            self.next = now + Duration::from_secs(10);
            let _ = self.wake.try_send(());
        }
        std::mem::take(&mut s.dirty)
    }
    pub(super) fn reading(&self) -> Reading {
        self.state.lock().map(|s| s.read).unwrap_or_default()
    }
    pub(super) fn set(&self, hwnd: isize, token: u64, percent: u8) {
        let current = Target::for_window(hwnd);
        if let Ok(mut s) = self.state.lock()
            && current.is_some()
            && s.target == current
            && s.set(token, percent)
        {
            let _ = self.wake.try_send(());
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            s.stop = true;
            s.write = None;
        }
        let _ = self.wake.try_send(());
    }
}
impl super::brightness_io::Device for Physical {
    fn read(&self) -> Option<u8> {
        self.level()
    }
    fn write(&self, value: u8) -> bool {
        self.set(value).is_ok()
    }
}
fn run(shared: Arc<Mutex<State>>, rx: mpsc::Receiver<()>) {
    let mut bound = None;
    let mut device: Option<Physical> = None;
    let mut ticket = 0u64;
    while rx.recv().is_ok() {
        let (target, epoch, write, sample) = {
            let Ok(mut s) = shared.lock() else { break };
            if s.stop {
                break;
            }
            (
                s.target,
                s.epoch,
                s.write.take(),
                std::mem::take(&mut s.sample),
            )
        };
        if bound != Some(epoch) {
            device = None;
            bound = Some(epoch);
        }
        let Some(target) = target else { continue };
        if !target.valid() {
            device = None;
        }
        if sample && device.is_none() {
            device = Physical::open(target);
            if device.is_some() {
                ticket = ticket.wrapping_add(1).max(1);
            }
        }
        // Authorization is checked on the worker after any blocking driver
        // call. The write still uses the exact physical object we sampled.
        let commit = write.and_then(|(token, value)| {
            let still = shared
                .lock()
                .is_ok_and(|s| !s.stop && s.epoch == epoch && s.read.token == token);
            (token == ticket && still && target.valid()).then_some(value)
        });
        // A failed write drops the handle and revokes its receipt. The next
        // scheduled sample may reopen this same monitor with a new ticket.
        let (level, _) = super::brightness_io::cycle(&mut device, commit);
        let reading = Reading {
            token: if level.is_some() { ticket } else { 0 },
            level,
        };
        if let Ok(mut s) = shared.lock()
            && !s.stop
            && s.epoch == epoch
            && s.read != reading
        {
            s.read = reading;
            s.dirty = true;
        }
    }
}
#[cfg(test)]
mod gpui_display_mailbox_tests {
    use super::*;
    #[test]
    fn future_old_unavailable_and_invalid_levels_cannot_schedule_a_write() {
        let mut s = State::default();
        assert!(!s.set(1, 44));
        s.read = Reading {
            token: 6,
            level: Some(62),
        };
        assert!(!s.set(5, 22) && !s.set(7, 22) && !s.set(6, 101));
        assert!(s.set(6, 43) && s.set(6, 51));
        assert_eq!(s.write, Some((6, 51)));
        s.bind(None, true);
        assert!(s.write.is_none() && !s.set(6, 0));
    }
}
