//! Native Settings shares the GPUI application with the desktop surfaces.
//! One session owns one editor and a private reply channel. The runtime
//! alone decides when to release hotkey suppression.
mod extras;
mod focus;
pub(crate) use focus::Foreground;
mod watch;
mod model;
mod studio;
mod surface;
pub(in crate::overlay) use surface::invalidate_material;
mod view;

use super::{App, Bounds, OverlayEvent, Sender, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use crate::config::Config;
use crate::overlay::model::Theme as SystemTheme;
use crate::settings_snapshot::Feedback;
use gpui::prelude::*;
use model::Draft;
use raw_window_handle::HasWindowHandle;
use std::sync::OnceLock;

type Handoff = async_channel::Receiver<Foreground>;

enum Command {
    Raise(Handoff),
    Feedback(Feedback),
}

pub(crate) struct Session(async_channel::Sender<Command>);

struct Request {
    draft: Draft,
    system: SystemTheme,
    events: Sender<OverlayEvent>,
    commands: async_channel::Receiver<Command>,
    handoff: Handoff,
}

// An accepted request can be cancelled while waiting for the launcher to
// hide. Transfer the close notification to the view only once it exists.
struct Opening(Option<Sender<OverlayEvent>>);
impl Drop for Opening {
    fn drop(&mut self) {
        if let Some(events) = self.0.take() {
            let _ = events.send(OverlayEvent::SettingsClosed);
        }
    }
}

fn hwnd(window: &gpui::Window) -> Option<isize> {
    // GPUI also has an inherent window_handle() for its logical handle.
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(win) => Some(win.hwnd.get()),
        _ => None,
    }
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
        handoff: Handoff,
    ) -> Option<Self> {
        // With an explicit WebView launcher, lazily reuse the dedicated
        // desktop loop. Never start a second app on shared-loop failure.
        crate::overlay::bar::native::ensure_desktop_loop();
        Self::enqueue(&opens().0, Draft::from_config(cfg, dock_enabled, status), system, events, handoff)
    }

    fn enqueue(
        queue: &async_channel::Sender<Request>,
        draft: Draft,
        system: SystemTheme,
        events: Sender<OverlayEvent>,
        handoff: Handoff,
    ) -> Option<Self> {
        let (tx, commands) = async_channel::unbounded();
        queue.try_send(Request { draft, system, events, commands, handoff }).ok()?;
        Some(Self(tx))
    }

    pub(crate) fn raise(&self, handoff: Handoff) {
        let _ = self.0.try_send(Command::Raise(handoff));
    }

    pub(crate) fn reply(&self, feedback: Feedback) {
        let _ = self.0.try_send(Command::Feedback(feedback));
    }
}

fn serve(cx: &mut App, service: Service) {
    cx.spawn(async move |cx| {
        while let Ok(Request { draft, system, events, commands, handoff }) = service.0.recv().await {
            let mut opening = Opening(Some(events.clone()));
            // Awaiting yields the same GPUI loop to its launcher hide task.
            let Ok(intent) = handoff.recv().await else { continue };
            let new_window = cx.update(|cx| {
                let (width, height) = cx.primary_display().map(|display| {
                    let screen = display.bounds().size;
                    studio::initial_size(f32::from(screen.width), f32::from(screen.height))
                }).unwrap_or(studio::DEFAULT_SIZE);
                let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
                cx.open_window(
                    WindowOptions {
                        // Explicitly show after creation on the owner thread.
                        // GPUI initialization or redraws must never take focus.
                        show: false,
                        focus: false,
                        // GPUI 0.2.2 clears its DComp surface to RGBA zero even
                        // with the standard titlebar. Keep ACCENT_DISABLED:
                        // Transparent installs a competing legacy accent.
                        window_background: gpui::WindowBackgroundAppearance::Opaque,
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(studio::MIN_SIZE.0), px(studio::MIN_SIZE.1))),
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
                continue;
            };
            let Ok(Some(raw)) = handle.update(cx, |view, window, _| {
                let Some(raw) = hwnd(window) else {
                    window.remove_window();
                    return None;
                };
                view.opened();
                Some(raw)
            }) else { continue };
            opening.0 = None;
            intent.present(raw);
            crate::logging::info("[gpui] native Settings opened");
            let _ = events.send(OverlayEvent::SettingsOpened);
            // The handle does not retain the view. Its Drop sends exactly one
            // close; the runtime then drops this Session's sender.
            while let Ok(command) = commands.recv().await {
                match command {
                    Command::Raise(handoff) => {
                        let Ok(intent) = handoff.recv().await else { continue };
                        // Resolve the live HWND again, after the barrier, and
                        // never take focus from the modal folder chooser.
                        let raw = handle.update(cx, |view, window, _| {
                            if view.picking_folder() { None } else { hwnd(window) }
                        });
                        match raw {
                            Ok(Some(raw)) => intent.present(raw),
                            Ok(None) => {}
                            Err(_) => break,
                        }
                    }
                    Command::Feedback(reply) => {
                        if handle.update(cx, |view, window, cx| view.receive(reply, window, cx)).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }).detach();
}

#[cfg(test)]
mod gpui_settings_lifetime_tests {
    use super::*;

    fn pending() -> Handoff { async_channel::bounded(1).1 }

    #[test]
    fn cancelled_hide_releases_hotkey_suppression_before_window_creation() {
        let (events, received) = crossbeam_channel::unbounded();
        let opening = Opening(Some(events));
        assert!(pending().try_recv().is_err());
        drop(opening);
        assert_eq!(received.try_recv().unwrap(), OverlayEvent::SettingsClosed);
        assert!(received.is_empty());
    }

    #[test]
    fn failed_start_releases_one_cold_open_and_rejects_later_opens() {
        let (queue, inbox) = async_channel::bounded(1);
        let owner = Service(inbox);
        let (events, received) = crossbeam_channel::unbounded();
        let open = || Session::enqueue(
            &queue, Draft::from_config(&Config::default(), false, "off"),
            SystemTheme::Dark, events.clone(), pending(),
        );
        let session = open().expect("open before GPUI startup");
        session.raise(pending());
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
            SystemTheme::Light, events, pending(),
        ).unwrap();
        let request = owner.0.try_recv().unwrap();
        drop(owner);
        assert!(received.is_empty());
        session.reply(Feedback::DockStatus("pending"));
        assert!(matches!(request.commands.try_recv(), Ok(Command::Feedback(_))));
        let (tx, rx) = async_channel::bounded(1);
        session.raise(rx);
        let Command::Raise(handoff) = request.commands.try_recv().unwrap() else { panic!("expected raise") };
        assert!(matches!(handoff.try_recv(), Err(async_channel::TryRecvError::Empty)));
        crate::overlay::host::HideAck::Settings(tx).complete();
        assert!(handoff.try_recv().is_ok());
        drop(request);
        assert!(session.0.is_closed());
    }
}
