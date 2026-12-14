//! Native Settings shares the launcher's GPUI loop. One session owns one
//! window and a private reply channel. Closing the window drops its editor;
//! the runtime alone decides when to release hotkey suppression or hand off
//! to the remaining advanced page.
mod model;
mod view;

use super::{App, Bounds, OverlayEvent, Sender, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use crate::config::Config;
use crate::overlay::model::Theme as SystemTheme;
use crate::settings_snapshot::Feedback;
use gpui::prelude::*;
use model::{Draft, Values};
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

static OPENS: OnceLock<async_channel::Sender<Request>> = OnceLock::new();

impl Session {
    pub(crate) fn open(
        cfg: &Config,
        dock_enabled: bool,
        status: &'static str,
        system: SystemTheme,
        events: Sender<OverlayEvent>,
    ) -> Option<Self> {
        if !super::only_mode() { return None; }
        let (tx, commands) = async_channel::unbounded();
        OPENS.get()?.try_send(Request {
            draft: Draft::new(Values::from_config(cfg, dock_enabled), status),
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
    let (tx, requests) = async_channel::bounded(1);
    if OPENS.set(tx).is_err() { return; }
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
                crate::logging::warn("[gpui] could not open Settings; using the full page");
                let _ = events.send(OverlayEvent::OpenAdvancedSettings);
                continue;
            };
            if handle.update(cx, |view, _, _| view.opened()).is_err() {
                let _ = events.send(OverlayEvent::SettingsClosed);
                continue;
            }
            crate::logging::info("[gpui] native Settings opened");
            let _ = events.send(OverlayEvent::SettingsOpened);
            // The handle does not retain the view. Its Drop sends exactly one
            // close/handoff; the runtime then drops this Session's sender.
            while let Ok(command) = commands.recv().await {
                if handle.update(cx, |view, window, cx| match command {
                    Command::Raise => window.activate_window(),
                    Command::Feedback(reply) => view.receive(reply, cx),
                }).is_err() {
                    break;
                }
            }
        }
    }).detach();
}
