//! Native Settings shares the launcher's GPUI loop. One session owns one
//! window and a private reply channel. Closing the window drops its editor;
//! the runtime alone decides when to release hotkey suppression.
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

pub(super) fn shutdown() {
    let (tx, rx) = opens();
    tx.close();
    while let Ok(pending) = rx.try_recv() {
        let _ = pending.events.send(OverlayEvent::SettingsClosed);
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
        let (tx, commands) = async_channel::unbounded();
        opens().0.try_send(Request {
            draft: Draft::from_config(cfg, dock_enabled, status),
            system,
            events,
            commands,
        }).ok()?;
        Some(Self(tx))
    }

    pub(crate) fn raise(&self) {
        let _ = self.0.try_send(Command::Raise);
    }

    pub(crate) fn reply(&self, feedback: Feedback) {
        let _ = self.0.try_send(Command::Feedback(feedback));
    }
}

pub(super) fn install(cx: &mut App) {
    if !super::only_mode() { return; }
    let requests = opens().1.clone();
    cx.spawn(async move |cx| {
        while let Ok(Request { draft, system, events, commands }) = requests.recv().await {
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
