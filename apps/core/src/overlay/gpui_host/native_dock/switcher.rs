//! Keep window enumeration and DWM work off the low-level keyboard hook.
use super::{DockTarget, GRANTED, Ordering, bridge, granted, wake_if_open};
use crate::dock_snapshot::DockGroup;
use crossbeam_channel::{Receiver, Sender};
use std::sync::{OnceLock, atomic::AtomicU32};

#[derive(Clone, Copy)]
pub(super) enum Input {
    Start(bool),
    Step(bool),
    Finish(bool),
}

static ACTIVE: AtomicU32 = AtomicU32::new(0);
type Message = (u32, Input);

fn queue() -> &'static (Sender<Message>, Receiver<Message>) {
    static INPUT: OnceLock<(Sender<Message>, Receiver<Message>)> = OnceLock::new();
    INPUT.get_or_init(crossbeam_channel::unbounded)
}

fn post(epoch: u32, input: Input) {
    // Bridge wakes coalesce. Preserve each Tab and a quick Alt release.
    let _ = queue().0.send((epoch, input));
    wake_if_open();
}

pub(crate) fn step(reverse: bool) -> bool {
    let epoch = GRANTED.load(Ordering::Acquire);
    if !super::owns(epoch) {
        return false;
    }
    if ACTIVE.load(Ordering::Acquire) == epoch {
        post(epoch, Input::Step(reverse));
    } else {
        let Ok(frame) = bridge().value.try_lock() else {
            return false;
        };
        if frame.epoch != epoch
            || !frame.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .groups
                    .iter()
                    .flat_map(|g| &g.windows)
                    .nth(1)
                    .is_some()
            })
        {
            return false;
        }
        drop(frame);
        ACTIVE.store(epoch, Ordering::Release);
        post(epoch, Input::Start(reverse));
    }
    true
}

pub(crate) fn finish(commit: bool) -> bool {
    let epoch = ACTIVE.swap(0, Ordering::AcqRel);
    if epoch == 0 {
        return false;
    }
    post(epoch, Input::Finish(commit));
    true
}

pub(super) fn pending(epoch: u32) -> impl Iterator<Item = Input> {
    queue()
        .1
        .try_iter()
        .filter_map(move |(owner, input)| (epoch == owner && granted(epoch)).then_some(input))
}

pub(super) struct Cycle {
    order: Vec<DockTarget>,
    index: usize,
}

impl Cycle {
    pub(super) fn start(groups: &[DockGroup], reverse: bool) -> Option<Self> {
        use windows_sys::Win32::{
            Foundation::{HWND, LPARAM},
            UI::WindowsAndMessaging::{EnumWindows, GetForegroundWindow},
        };
        unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
            unsafe { (*(data as *mut Vec<isize>)).push(hwnd as isize) };
            1
        }
        // Dock slots stay pinned across foreground changes. Use desktop Z
        // order instead and freeze it until the user releases Alt.
        let mut z = Vec::<isize>::new();
        unsafe {
            EnumWindows(Some(collect), (&mut z as *mut Vec<isize>) as LPARAM);
        }
        let mut order: Vec<_> = groups
            .iter()
            .flat_map(|g| &g.windows)
            .map(|w| w.target)
            .collect();
        order.sort_by_cached_key(|target| {
            z.iter()
                .position(|h| *h == target.hwnd)
                .unwrap_or(usize::MAX)
        });
        let foreground = unsafe { GetForegroundWindow() } as isize;
        let current = order.iter().position(|t| t.hwnd == foreground);
        let index = next(order.len(), current, reverse)?;
        Some(Self { order, index })
    }

    pub(super) fn advance(&mut self, reverse: bool, live: impl Fn(DockTarget) -> bool) {
        for _ in 0..self.order.len() {
            self.index = next(self.order.len(), Some(self.index), reverse).unwrap();
            if live(self.selected()) {
                break;
            }
        }
    }

    pub(super) fn selected(&self) -> DockTarget {
        self.order[self.index]
    }
    pub(super) fn position(&self) -> String {
        format!("{} / {}", self.index + 1, self.order.len())
    }
}

fn next(count: usize, current: Option<usize>, reverse: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(if reverse {
        (current.unwrap_or(0) + count - 1) % count
    } else {
        current.map_or(0, |i| (i + 1) % count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cycles_by_window_skipping_retired_targets_even_with_the_same_owner() {
        let target = |hwnd| DockTarget {
            hwnd,
            pid: 7,
            thread: 9,
            generation: 1,
        };
        let mut cycle = Cycle {
            order: vec![target(1), target(2), target(3)],
            index: 0,
        };
        let replacement = DockTarget {
            generation: 2,
            ..target(2)
        };
        let live = |t| [target(1), replacement, target(3)].contains(&t);
        cycle.advance(false, live);
        assert_eq!(cycle.selected(), target(3));
        cycle.advance(true, live);
        assert_eq!(cycle.selected(), target(1));
    }
    #[test]
    fn navigation_wraps_and_handles_a_foreground_outside_the_dock() {
        assert_eq!(next(0, None, false), None);
        assert_eq!(next(3, None, false), Some(0));
        assert_eq!(next(3, None, true), Some(2));
        assert_eq!(next(3, Some(0), true), Some(2));
        assert_eq!(next(3, Some(2), false), Some(0));
        assert_eq!(next(3, Some(0), false), Some(1));
    }
}
