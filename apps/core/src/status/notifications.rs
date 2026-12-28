//! One bounded WinRT worker; per-popup subscriptions never inherit an older
//! popup's text. Neither the UI thread nor the worker requests permission.
use super::{NotificationEntry, notification_entry};
use std::{
    sync::{Mutex, OnceLock, mpsc},
    time::Instant,
};
use windows::UI::Notifications::{
    Management::{UserNotificationListener as Listener, UserNotificationListenerAccessStatus},
    NotificationKinds,
};

#[path = "notification_policy.rs"]
pub(crate) mod policy;
use policy::{Feed, View};

const LIMIT: usize = 30;
struct Job {
    remove: Vec<NotificationEntry>,
    reply: mpsc::Sender<View>,
    requested: Instant,
}

fn allowed(listener: &Listener) -> bool {
    matches!(
        listener.GetAccessStatus(),
        Ok(UserNotificationListenerAccessStatus::Allowed)
    )
}

fn execute(job: &Job) -> Option<Vec<NotificationEntry>> {
    let listener = Listener::Current().ok()?;
    if !allowed(&listener) {
        return None;
    }
    // RemoveNotification takes only a reusable numeric ID. Check the current
    // item immediately before each operation, never call ClearNotifications.
    policy::remove_exact(
        &job.remove,
        || job.requested.elapsed() < policy::TIMEOUT && allowed(&listener),
        |id| {
            listener
                .GetNotification(id)
                .ok()
                .and_then(|item| notification_entry(&item))
        },
        |id| listener.RemoveNotification(id).ok(),
    )?;
    let items = listener
        .GetNotificationsAsync(NotificationKinds::Toast)
        .ok()?
        .get()
        .ok()?;
    let mut entries = Vec::new();
    for i in 0..items.Size().ok()? {
        let item = items.GetAt(i).ok()?;
        if let Some(row) = notification_entry(&item) {
            entries.push(row);
        }
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.ticks));
    entries.truncate(LIMIT);
    if !allowed(&listener) || job.requested.elapsed() >= policy::TIMEOUT {
        return None;
    }
    Some(entries)
}

fn worker() -> &'static mpsc::SyncSender<Job> {
    static TX: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(3);
        let result = std::thread::Builder::new()
            .name("nex-notifications".into())
            .spawn(move || {
                use windows::Win32::System::WinRT::{
                    RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
                };
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                    return;
                }
                for job in rx {
                    let result = if job.requested.elapsed() < policy::TIMEOUT {
                        execute(&job)
                    } else {
                        None
                    };
                    let _ = job
                        .reply
                        .send(result.map_or(View::Unavailable, View::Ready));
                }
                unsafe { RoUninitialize() };
            });
        if result.is_err() {
            crate::logging::warn("[nex][status] notification worker unavailable");
        }
        tx
    })
}

pub(crate) fn submit(remove: Vec<NotificationEntry>, requested: Instant) -> mpsc::Receiver<View> {
    let (reply, rx) = mpsc::channel();
    // If overloaded or disconnected the receiver closes, clearing the old rows.
    let _ = worker().try_send(Job {
        remove,
        reply,
        requested,
    });
    rx
}

// Compatibility presenter: keep its subscription separate from GPUI. No
// Calendar data goes into the fallback page while the native strip owns input.
static PAGE: Mutex<Option<Feed>> = Mutex::new(None);
pub(crate) fn update_page(enabled: bool, status: &mut super::Status) -> bool {
    let mut page = PAGE.lock().unwrap_or_else(|p| p.into_inner());
    if !enabled {
        *page = None;
    }
    let view = if enabled {
        let feed = page.get_or_insert_with(Feed::default);
        feed.poll(Instant::now(), submit);
        &feed.view
    } else {
        &View::Checking
    };
    let (available, rows) = match view {
        View::Checking => (None, &[][..]),
        View::Unavailable => (Some(false), &[][..]),
        View::Ready(rows) => (Some(true), rows.as_slice()),
    };
    if status.notifications_available == available && status.notifications == rows {
        return false;
    }
    status.notifications_available = available;
    status.notifications = rows.to_vec();
    true
}

pub(super) fn dismiss_page(id: Option<u32>) {
    let mut page = PAGE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(feed) = page.as_mut()
        && let View::Ready(rows) = &feed.view
    {
        let batch = rows
            .iter()
            .filter(|r| id.is_none_or(|i| i == r.id))
            .cloned()
            .collect();
        feed.dismiss(batch, Instant::now(), submit);
    }
}
