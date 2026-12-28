//! Pure cache and receipt policies. A timeout drops the receiver too, so
//! an older read can never refill a newer or already closed popup.
use super::NotificationEntry;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) const TIMEOUT: Duration = Duration::from_secs(4);
const INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Checking,
    Unavailable,
    Ready(Vec<NotificationEntry>),
}

pub(super) fn matches_receipt(
    expected: &NotificationEntry,
    current: Option<&NotificationEntry>,
) -> bool {
    !expected.app_id.is_empty() && expected.ticks > 0 && Some(expected) == current
}

#[derive(Default)]
pub(crate) struct Feed {
    pub(crate) view: View,
    pending: Option<(Instant, mpsc::Receiver<View>)>,
    next: Option<Instant>,
}
type Submit = fn(Vec<NotificationEntry>, Instant) -> mpsc::Receiver<View>;
impl Feed {
    pub(crate) fn poll(&mut self, now: Instant, submit: Submit) {
        if let Some((start, rx)) = &self.pending {
            self.view = match rx.try_recv() {
                _ if now.saturating_duration_since(*start) >= TIMEOUT => View::Unavailable,
                Ok(view) => view,
                Err(mpsc::TryRecvError::Disconnected) => View::Unavailable,
                Err(mpsc::TryRecvError::Empty) => return,
            };
            self.pending = None;
            self.next = Some(now + INTERVAL);
        }
        if self.next.is_none_or(|next| now >= next) {
            self.pending = Some((now, submit(Vec::new(), now)));
        }
    }
    pub(crate) fn dismiss(&mut self, batch: Vec<NotificationEntry>, now: Instant, submit: Submit) {
        if let View::Ready(rows) = &self.view
            && !batch.is_empty()
            && batch
                .iter()
                .all(|r| rows.iter().filter(|x| x.id == r.id).count() == 1 && rows.contains(r))
        {
            self.pending = Some((now, submit(batch, now)));
            self.view = View::Checking;
        }
    }
}

pub(super) fn remove_exact(
    displayed: &[NotificationEntry],
    mut allowed: impl FnMut() -> bool,
    mut fetch: impl FnMut(u32) -> Option<NotificationEntry>,
    mut remove: impl FnMut(u32) -> Option<()>,
) -> Option<()> {
    for expected in displayed {
        if !allowed() {
            return None;
        }
        let current = fetch(expected.id);
        if matches_receipt(expected, current.as_ref()) {
            if !allowed() {
                return None;
            }
            remove(expected.id)?;
        }
    }
    Some(())
}

#[cfg(test)]
mod gpui_notification_policy_tests {
    use super::*;
    fn toast(id: u32) -> NotificationEntry {
        NotificationEntry {
            id,
            ticks: 133_000_000_000_000_123,
            created: 1_655_526_400,
            app: "Example".into(),
            app_id: "fixture.package".into(),
            title: "private title".into(),
            body: "private body".into(),
        }
    }
    fn never(_: Vec<NotificationEntry>, _: Instant) -> mpsc::Receiver<View> {
        panic!("unexpected notification request")
    }
    #[test]
    fn clearing_the_batch_never_touches_new_or_replaced_notifications() {
        let mut removed = Vec::new();
        let shown = [toast(1), toast(2), toast(3), toast(4), toast(5)];
        let now = [
            toast(6),
            toast(1),
            NotificationEntry {
                ticks: toast(2).ticks + 1,
                ..toast(2)
            },
            NotificationEntry {
                app_id: "replacement".into(),
                ..toast(3)
            },
            NotificationEntry {
                body: "updated".into(),
                ..toast(4)
            },
        ];
        remove_exact(
            &shown,
            || true,
            |id| now.iter().find(|x| x.id == id).cloned(),
            |id| {
                removed.push(id);
                Some(())
            },
        )
        .unwrap();
        assert_eq!(removed, [1]);
    }
    #[test]
    fn revocation_during_lookup_blocks_removal() {
        let mut checks = 0;
        let result = remove_exact(
            &[toast(8)],
            || {
                checks += 1;
                checks == 1
            },
            |id| Some(toast(id)),
            |_| panic!("cannot remove after permission loss"),
        );
        assert!(result.is_none());
    }
    #[test]
    fn denied_disconnected_and_hung_reads_evict_text_and_drop_late_results() {
        let now = Instant::now();
        for mode in 0..3 {
            let (tx, rx) = mpsc::channel();
            let mut feed = Feed {
                view: View::Ready(vec![toast(7)]),
                pending: Some((now, rx)),
                next: None,
            };
            match mode {
                0 => tx.send(View::Unavailable).unwrap(),
                1 => {
                    drop(tx);
                    feed.poll(now, never);
                    assert!(feed.view == View::Unavailable);
                    continue;
                }
                _ => (),
            }
            feed.poll(if mode == 2 { now + TIMEOUT } else { now }, never);
            assert!(feed.view == View::Unavailable);
            assert!(tx.send(View::Ready(vec![toast(1)])).is_err());
        }
    }
    #[test]
    fn stale_or_ambiguous_rows_cannot_submit_and_a_new_popup_starts_empty() {
        let mut feed = Feed::default();
        assert!(feed.view == View::Checking);
        feed.view = View::Ready(vec![toast(7), toast(7)]);
        feed.dismiss(vec![toast(7)], Instant::now(), never);
        feed.dismiss(vec![toast(8)], Instant::now(), never);
        assert!(feed.pending.is_none());
    }
    #[test]
    fn a_dismiss_supersedes_any_pending_read_and_requires_fresh_readback() {
        let now = Instant::now();
        let (old, rx) = mpsc::channel();
        let mut feed = Feed {
            view: View::Ready(vec![toast(7)]),
            pending: Some((now, rx)),
            next: None,
        };
        feed.dismiss(vec![toast(7)], now, |items, _| {
            assert_eq!(items, [toast(7)]);
            let (tx, rx) = mpsc::channel();
            tx.send(View::Ready(Vec::new())).unwrap();
            rx
        });
        assert!(old.send(View::Ready(vec![toast(7)])).is_err());
        assert!(feed.view == View::Checking);
        feed.poll(now, never);
        assert!(feed.view == View::Ready(Vec::new()));
    }
    #[test]
    fn timestamps_and_app_identity_stay_out_of_legacy_json_and_diagnostics() {
        let item = toast(987654);
        let json = serde_json::to_string(&item).unwrap();
        assert!(!json.contains("fixture.package") && !json.contains("ticks"));
        let diag = format!("{item:?}");
        for private in ["private title", "private body", "fixture.package", "987654"] {
            assert!(!diag.contains(private));
        }
    }
}
