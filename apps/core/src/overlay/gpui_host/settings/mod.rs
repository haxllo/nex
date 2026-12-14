//! Native Settings shares the GPUI application with the desktop surfaces.
//! One session owns one editor and a private reply channel. The runtime
//! alone decides when to release hotkey suppression.
mod extras;
mod watch;
mod model;
mod view;

use super::{App, Bounds, OverlayEvent, Sender, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use crate::config::Config;
use crate::overlay::model::Theme as SystemTheme;
use crate::settings_snapshot::Feedback;
use gpui::prelude::*;
use model::Draft;
use std::sync::OnceLock;

enum Command {
    Raise,
    Feedback(Feedback),
}

pub(crate) struct Session(async_channel::Sender<Command>);

struct Request {
    draft: Draft,
    system: SystemTheme,
    events: Sender<OverlayEvent>,
    commands: async_channel::Receiver<Command>,
}

// Install the queue on first use so an early Settings command cannot
// accidentally construct a WebView while the GPUI loop is starting.
fn opens() -> &'static (async_channel::Sender<Request>, async_channel::Receiver<Request>) {
    static Q: OnceLock<(async_channel::Sender<Request>, async_channel::Receiver<Request>)> = OnceLock::new();
    Q.get_or_init(|| async_channel::bounded(1))
}

/// Exactly one application is selected at startup. Give its thread the
/// inbox *before* spawn, not after the first window: a failed spawn, early
/// return, or cancelled task must also release any pending cold open.
pub(in crate::overlay) struct Service(async_channel::Receiver<Request>);

impl Service {
    pub(in crate::overlay) fn new() -> Self {
        Self(opens().1.clone())
    }

    pub(in crate::overlay) fn install(self, cx: &mut App) {
        serve(cx, self);
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Close before draining. A concurrent open either queued a request
        // that we now release, or sees the closed channel synchronously.
        self.0.close();
        while let Ok(pending) = self.0.try_recv() {
            let _ = pending.events.send(OverlayEvent::SettingsClosed);
        }
    }
}

impl Session {
    pub(crate) fn open(
        cfg: &Config,
        dock_enabled: bool,
        status: &'static str,
        system: SystemTheme,
        events: Sender<OverlayEvent>,
    ) -> Option<Self> {
        // With an explicit WebView launcher, lazily reuse the dedicated
        // desktop loop. Never start a second app on shared-loop failure.
        crate::overlay::bar::native::ensure_desktop_loop();
        Self::enqueue(&opens().0, Draft::from_config(cfg, dock_enabled, status), system, events)
    }

    fn enqueue(
        queue: &async_channel::Sender<Request>,
        draft: Draft,
        system: SystemTheme,
        events: Sender<OverlayEvent>,
    ) -> Option<Self> {
        let (tx, commands) = async_channel::unbounded();
        queue.try_send(Request { draft, system, events, commands }).ok()?;
        Some(Self(tx))
    }

    pub(crate) fn raise(&self) {
        let _ = self.0.try_send(Command::Raise);
    }

    pub(crate) fn reply(&self, feedback: Feedback) {
        let _ = self.0.try_send(Command::Feedback(feedback));
    }
}

fn serve(cx: &mut App, service: Service) {
    cx.spawn(async move |cx| {
        while let Ok(Request { draft, system, events, commands }) = service.0.recv().await {
            let new_window = cx.update(|cx| {
                let bounds = Bounds::centered(None, size(px(680.), px(502.)), cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(580.), px(408.))),
                        titlebar: Some(TitlebarOptions {
                            title: Some("Nex Settings".into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| view::Settings::new(draft, system, events.clone(), window, cx))
                    },
                )
            });
            let Ok(Ok(handle)) = new_window else {
                crate::logging::warn("[gpui] could not open native Settings; releasing hotkey suppression");
                let _ = events.send(OverlayEvent::SettingsClosed);
                continue;
            };
            if handle.update(cx, |view, _, _| view.opened()).is_err() {
                let _ = events.send(OverlayEvent::SettingsClosed);
                continue;
            }
            crate::logging::info("[gpui] native Settings opened");
            let _ = events.send(OverlayEvent::SettingsOpened);
            // The handle does not retain the view. Its Drop sends exactly one
            // close; the runtime then drops this Session's sender.
            while let Ok(command) = commands.recv().await {
                if handle.update(cx, |view, window, cx| match command {
                    Command::Raise => window.activate_window(),
                    Command::Feedback(reply) => view.receive(reply, window, cx),
                }).is_err() {
                    break;
                }
            }
        }
    }).detach();
}

#[cfg(test)]
mod gpui_settings_lifetime_tests {
    use super::*;

    #[test]
    fn failed_start_releases_one_cold_open_and_rejects_later_opens() {
        let (queue, inbox) = async_channel::bounded(1);
        let owner = Service(inbox);
        let (events, received) = crossbeam_channel::unbounded();
        let open = || Session::enqueue(
            &queue, Draft::from_config(&Config::default(), false, "off"),
            SystemTheme::Dark, events.clone(),
        );
        let session = open().expect("open before GPUI startup");
        session.raise();
        assert!(received.is_empty());
        drop(owner);
        assert!(matches!(received.try_recv(), Ok(OverlayEvent::SettingsClosed)));
        assert!(session.0.is_closed());
        // A rejected open releases suppression synchronously. It must not
        // also post a late SettingsClosed against a subsequent session.
        assert!(open().is_none());
        assert!(received.is_empty());
    }

    #[test]
    fn accepted_window_owns_its_close_independently_of_the_inbox() {
        let (queue, inbox) = async_channel::bounded(1);
        let owner = Service(inbox);
        let (events, received) = crossbeam_channel::unbounded();
        let session = Session::enqueue(
            &queue, Draft::from_config(&Config::default(), false, "off"),
            SystemTheme::Light, events,
        ).unwrap();
        let request = owner.0.try_recv().unwrap();
        drop(owner);
        assert!(received.is_empty());
        session.raise();
        assert!(matches!(request.commands.try_recv(), Ok(Command::Raise)));
        drop(request);
        assert!(session.0.is_closed());
    }
}
