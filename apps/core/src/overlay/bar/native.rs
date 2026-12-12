//! Opt-in opaque renderer. BarWindow remains the only AppBar owner throughout.
//! The fallback keeps painting until *both* the GPUI strip and popup presenter answer.
mod clock;
mod level_policy;
mod menu;
mod menu_model;
mod menu_policy;
mod policy;
mod render;
mod sound;
mod window;
use super::{BarConfig, BarWindow, PresenterCommand, presenter_command};
use crate::overlay::ipc::BarAction;
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use window::Band;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Menu,
    Search,
    Update,
    Network,
    Bluetooth,
    Sound,
    Display,
    Clock,
}
impl Hit {
    fn native_menu(self) -> bool {
        matches!(
            self,
            Self::Menu | Self::Network | Self::Bluetooth | Self::Display | Self::Sound
        )
    }
    fn align_start(self) -> bool {
        matches!(self, Self::Menu | Self::Sound | Self::Display)
    }
    fn route(self) -> Option<&'static str> {
        Some(match self {
            Self::Clock => "bar-clock-button",
            Self::Menu
            | Self::Network
            | Self::Bluetooth
            | Self::Display
            | Self::Sound
            | Self::Search
            | Self::Update => {
                return None;
            }
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Clock {
    date: String,
    time: String,
}
#[derive(Clone, PartialEq, Eq)]
struct Model {
    surface: u32,
    ink: u32,
    light_surface: bool,
    open: Option<Hit>,
    update: Option<String>,
    clock: Clock,
    wired: bool,
    network: bool,
    bluetooth: bool,
    muted: bool,
    battery: Option<crate::status::Battery>,
    privacy: crate::status::Privacy,
}
impl Model {
    fn capture(config: &BarConfig, machine: &crate::status::Status, clock: Clock) -> Self {
        let colour = super::bar_colour(config);
        let light_surface = super::surface_is_light(colour);
        Self {
            surface: ((colour & 255) << 16) | (colour & 0xff00) | ((colour >> 16) & 255),
            light_surface,
            open: None,
            ink: render::appearance::base_ink(light_surface),
            update: config.update.clone().filter(|s| !s.trim().is_empty()),
            clock,
            wired: machine
                .networks
                .iter()
                .any(|n| n.kind == "ethernet" && n.connected),
            network: machine.network,
            bluetooth: machine.bluetooth,
            muted: machine.audio.is_some_and(|a| a.muted),
            battery: machine.battery,
            privacy: machine.privacy,
        }
    }
}
enum Reply {
    UnsupportedLayout,
    Frame(isize),
    Hit(Hit, i32, Option<menu::Foreground>),
    Pong,
    Presenter(bool),
    MenuReady(usize),
    SetLevel(usize, u64, menu_model::Rail, u8),
    MenuDone(usize, u64, Option<menu_model::Choice>),
    AudioAction(usize, u64, menu_model::Choice),
    MenuFailed(usize),
    Popup(usize, Hit, Option<PresenterCommand>),
}
enum Control {
    Model(Model),
    OpenMenu(menu::Request),
    Ping,
}
// A fast click can leave the strip before the host ever samples the cursor.
// Wake its message pump instead of keeping a 60-Hz timer over native controls.
static WAKE: AtomicBool = AtomicBool::new(false);
pub(super) fn take_wake() -> bool {
    WAKE.swap(false, Ordering::AcqRel)
}
#[derive(Clone)]
struct Events {
    tx: mpsc::Sender<Reply>,
    hwnd: isize,
    alive: Arc<AtomicBool>,
}
impl Events {
    fn send(&self, event: Reply) -> Result<(), ()> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(());
        }
        self.tx.send(event).map_err(|_| ())?;
        if !WAKE.swap(true, Ordering::AcqRel) {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(self.hwnd as _, 0, 0, 0);
            }
        }
        Ok(())
    }
}
struct Prepare {
    token: usize,
    band: Band,
    model: Model,
    alive: Arc<AtomicBool>,
    events: Events,
    control: async_channel::Receiver<Control>,
}
static START: OnceLock<async_channel::Sender<Prepare>> = OnceLock::new();
static NEXT: AtomicUsize = AtomicUsize::new(1);
fn opted_in() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("NEX_GPUI_OPAQUE_BAR").as_deref() == Ok("1"))
}
struct Session {
    token: usize,
    band: Band,
    alive: Arc<AtomicBool>,
    events: mpsc::Receiver<Reply>,
    sender: Events,
    control: async_channel::Sender<Control>,
    hwnd: isize,
    model: Model,
    clock: Clock,
    next_ping: Instant,
    next_page: Instant,
    next_clock: Instant,
    presenter_ready: bool,
    web_request: usize,
    popup_due: Option<Instant>,
    menu: Option<menu::Lease>,
    last_popup: Option<Hit>,
    last_ui: Instant,
    last_page: Instant,
    started: Instant,
    probe_pending: bool,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        window::withdraw(self.hwnd, self.token);
        self.control.close();
    }
}
#[derive(Default)]
pub(super) struct Controller {
    session: Option<Session>,
    retry: Option<Instant>,
    last_gate: Option<&'static str>,
}
impl BarWindow {
    pub(super) fn stop_strip(&mut self) {
        let was_live = self.popup_only;
        // Revoke the click generation and cloak native *before* returning the edge
        // to the WebView. Never briefly expose two independently live input owners.
        self.strip.session.take();
        self.popup_only = false;
        if was_live {
            if let Some(page) = self.page.as_ref() {
                // Already queued evaluations run first, then the old session is
                // closed and its parked clicks are discarded, not replayed on fallback.
                let _=page.evaluate_script("window.__NEX_BAR_CLOSE_POPUP__?.();window.__NEX_BAR_POPUP__='';window.__NEX_BAR_CMD__='';");
            }
            self.menu_rect = None;
            let _ = self.apply_region();
            self.pending = Default::default();
            self.pending_read = Default::default();
            crate::logging::info("[nex][bar] WebView strip restored");
        }
    }
    pub(super) fn drive_strip(&mut self, shown: bool, config: &BarConfig) {
        if !opted_in() {
            return;
        }
        let start = START.get();
        let band = if shown && config.background.is_opaque() {
            window::from_host(self.hwnd.0 as _)
        } else {
            None
        };
        let gate = if !shown {
            None
        } else if !config.background.is_opaque() {
            Some("Black or White is required for this preview")
        } else if crate::overlay::gpui_host::owner_hwnd().is_none() {
            Some("native GPUI launcher window is unavailable")
        } else if start.is_none() {
            Some("GPUI AppBar bridge was not installed")
        } else if band.is_none() {
            Some("invalid or unsupported shell band geometry")
        } else {
            None
        };
        if gate != self.strip.last_gate {
            self.strip.last_gate = gate;
            if let Some(reason) = gate {
                crate::logging::warn(&format!("[nex][bar] GPUI preview unavailable: {reason}"));
            }
        }
        let band = if gate.is_none() { band } else { None };
        if self
            .strip
            .session
            .as_ref()
            .is_some_and(|s| Some(s.band) != band)
        {
            self.stop_strip();
        }
        let (Some(start), Some(band)) = (start, band) else {
            return;
        };
        let now = Instant::now();
        if self.strip.session.is_none() {
            if self.menu_rect.is_some() || self.strip.retry.is_some_and(|t| now < t) {
                return;
            }
            let (tx, events) = mpsc::channel();
            let (control, rx) = async_channel::bounded(6);
            let alive = Arc::new(AtomicBool::new(true));
            let (clock, next_clock) = clock::read(now);
            let model = Model::capture(config, &self.machine, clock.clone());
            let sender = Events {
                tx,
                hwnd: self.hwnd.0 as _,
                alive: alive.clone(),
            };
            let token = NEXT.fetch_add(1, Ordering::Relaxed);
            let prep = Prepare {
                token,
                band,
                model: model.clone(),
                alive: alive.clone(),
                events: sender.clone(),
                control: rx,
            };
            if start.try_send(prep).is_err() {
                crate::logging::warn("[nex][bar] GPUI preview fallback: prepare queue unavailable");
                self.strip.retry = Some(now + Duration::from_secs(20));
                return;
            }
            self.strip.session = Some(Session {
                token,
                band,
                alive,
                events,
                sender,
                control,
                hwnd: 0,
                model,
                clock,
                next_clock,
                presenter_ready: false,
                next_ping: now,
                next_page: now,
                popup_due: None,
                web_request: 0,
                menu: None,
                last_popup: None,
                last_ui: now,
                last_page: now,
                started: now,
                probe_pending: false,
            });
        }
        if let Err(reason) = self.poll_strip(config, now) {
            crate::logging::warn(&format!("[nex][bar] GPUI preview fallback: {reason}"));
            self.stop_strip();
            self.strip.retry = Some(now + Duration::from_secs(20));
        }
    }
    fn poll_strip(&mut self, config: &BarConfig, now: Instant) -> Result<(), &'static str> {
        let s = self.strip.session.as_mut().ok_or("session missing")?;
        let mut hits = Vec::new();
        let mut popups = Vec::new();
        while let Ok(reply) = s.events.try_recv() {
            match reply {
                Reply::UnsupportedLayout => return Err("native controls do not fit in the band"),
                Reply::Frame(h) => {
                    s.hwnd = h;
                    s.last_ui = now
                }
                Reply::Pong => s.last_ui = now,
                Reply::MenuReady(t) => {
                    if let Some(menu) = s.menu.as_mut().filter(|m| m.token() == t) {
                        menu.due = None;
                    }
                }
                Reply::SetLevel(token, revision, menu_model::Rail::Brightness, value) => {
                    if let Some(menu) = s.menu.as_ref().filter(|m| {
                        m.token() == token && m.revision == revision && m.hit == Hit::Display
                    }) && menu.brightness_token == self.machine.brightness_generation
                        && self.machine.brightness.is_some()
                    {
                        self.brightness
                            .set(self.hwnd.0 as _, menu.brightness_token, value);
                    }
                }
                Reply::SetLevel(t, revision, rail, value) => {
                    if let Some(lease) = s
                        .menu
                        .as_ref()
                        .filter(|m| m.hit == Hit::Sound && m.token() == t && m.revision == revision)
                        && let Some(action) = lease.sound.as_ref().and_then(|b| {
                            b.change(
                                &self.machine,
                                rail,
                                crate::audio_mixer::intent::Change::Level(value),
                            )
                        })
                    {
                        crate::status::apply_checked_audio(action);
                    }
                }
                Reply::AudioAction(t, revision, choice) => {
                    if let Some(binding) = s
                        .menu
                        .as_ref()
                        .filter(|m| m.hit == Hit::Sound && m.token() == t && m.revision == revision)
                        .and_then(|m| m.sound.as_ref())
                    {
                        let action = match choice {
                            menu_model::Choice::AudioMute { rail, was } => binding.change(
                                &self.machine,
                                rail,
                                crate::audio_mixer::intent::Change::Mute { was },
                            ),
                            menu_model::Choice::Device { flow, slot } => {
                                binding.select(&self.machine, flow, slot)
                            }
                            _ => None,
                        };
                        if let Some(action) = action {
                            crate::status::apply_checked_audio(action);
                        }
                    }
                }
                Reply::MenuDone(t, revision, choice) => {
                    if s.menu.as_ref().is_some_and(|m| m.token() == t) {
                        let Some(lease) = s.menu.take() else { continue };
                        if lease.revision != revision {
                            continue;
                        }
                        match choice {
                            Some(menu_model::Choice::Nex(id))
                                if lease.hit == Hit::Menu
                                    && menu::allowed(id, config.game_mode) =>
                            {
                                super::dispatch_bar_action(
                                    &self.actions,
                                    BarAction::Menu(id.into()),
                                )
                            }
                            Some(menu_model::Choice::DockAutoHide(on))
                                if lease.hit == Hit::Display && on != config.dock_auto_hide =>
                            {
                                super::dispatch_bar_action(
                                    &self.actions,
                                    BarAction::DockAutoHide(on),
                                )
                            }
                            Some(menu_model::Choice::Windows(hit)) if lease.hit == hit => match hit
                            {
                                Hit::Sound => super::dispatch_bar_action(
                                    &self.actions,
                                    BarAction::SystemSound,
                                ),
                                Hit::Display => {
                                    super::open_system_settings("ms-settings:display", "display")
                                }
                                Hit::Network => super::dispatch_bar_action(
                                    &self.actions,
                                    BarAction::SystemNetwork,
                                ),
                                Hit::Bluetooth => super::open_system_settings(
                                    "ms-settings:bluetooth",
                                    "Bluetooth",
                                ),
                                _ => {}
                            },
                            Some(menu_model::Choice::Radio { panel, on }) => {
                                if let Some(r) = menu_model::radio_action(
                                    lease.hit,
                                    panel,
                                    on,
                                    lease.radio_id.as_deref(),
                                    &self.machine,
                                ) {
                                    crate::status::set_checked_radio(r, on);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Reply::MenuFailed(t) => {
                    if s.menu.as_ref().is_some_and(|m| m.token() == t) {
                        return Err("native dropdown could not prepare a usable window");
                    }
                }
                Reply::Presenter(ready) => {
                    s.probe_pending = false;
                    s.presenter_ready = ready;
                    if ready {
                        s.last_page = now;
                    } else if self.popup_only {
                        return Err("popup presenter stopped answering");
                    }
                }
                Reply::Hit(hit, edge, fg) if self.popup_only => hits.push((hit, edge, fg)),
                Reply::Hit(..) => {}
                Reply::Popup(token, _, _) if token != s.web_request => {}
                Reply::Popup(_, hit, Some(cmd)) if self.popup_only => {
                    s.popup_due = None;
                    s.last_popup = matches!(cmd, PresenterCommand::Popup(_)).then_some(hit);
                    popups.push(cmd)
                }
                Reply::Popup(_, _, None) => {
                    return Err("popup presenter returned no valid rectangle");
                }
                Reply::Popup(..) => {}
            }
        }
        if s.control.is_closed() {
            return Err("native window or its control channel closed before handoff");
        }
        if now.duration_since(s.last_ui) > Duration::from_secs(9) {
            return Err("native renderer did not answer its heartbeat");
        }
        if now.duration_since(s.last_page) > Duration::from_secs(30) {
            return Err("WebView presenter heartbeat expired");
        }
        if s.menu
            .as_ref()
            .and_then(|m| m.due)
            .is_some_and(|t| now >= t)
        {
            return Err("native dropdown failed to present a correctly sized frame");
        }
        if s.popup_due.is_some_and(|at| now >= at) {
            return Err("popup presenter did not acknowledge the click");
        }
        if !self.popup_only && now.duration_since(s.started) > Duration::from_secs(12) {
            return Err(if !s.presenter_ready {
                "handoff timed out waiting for popup presenter"
            } else if s.hwnd == 0 {
                "handoff timed out waiting for first correctly sized native frame"
            } else {
                "handoff timed out waiting for an idle strip"
            });
        }
        if now >= s.next_ping {
            s.next_ping = now + Duration::from_secs(2);
            if s.control.try_send(Control::Ping).is_err() {
                return Err("native renderer heartbeat could not be queued");
            }
        }
        if now >= s.next_page && !s.probe_pending {
            s.next_page = now + Duration::from_secs(if s.presenter_ready { 18 } else { 1 });
            let reply = s.sender.clone();
            // This tests only the page-hosted popup handlers.
            // Neither the strip clock nor a paint receipt depends on DOM timers.
            const JS: &str = "typeof window.__NEX_BAR_TOGGLE_POPUP__ === 'function'";
            if self.page.as_ref().is_none_or(|page| {
                page.evaluate_script_with_callback(JS, move |v| {
                    let _ = reply.send(Reply::Presenter(v == "true"));
                })
                .is_err()
            }) {
                return Err("could not probe the popup presenter");
            }
            s.probe_pending = true;
        }
        if now >= s.next_clock {
            (s.clock, s.next_clock) = clock::read(now);
        }
        let mut model = Model::capture(config, &self.machine, s.clock.clone());
        if s.menu
            .as_ref()
            .is_some_and(|menu| menu.changed(&model, config.game_mode))
        {
            if let Some(old) = s.menu.take() {
                old.close_from_strip();
            }
        }
        // Escape, an outside click or a panel command can dismiss without
        // clicking the strip again. The applied host region is authoritative.
        if let Some(menu) = s.menu.as_mut() {
            menu.refresh(
                config.game_mode,
                config.dock_auto_hide,
                &self.machine,
                self.machine_revision,
            )?;
        }
        model.open = s
            .menu
            .as_ref()
            .map(|m| m.hit)
            .or(self.menu_rect.as_ref().and(s.last_popup));
        if s.model != model {
            if s.control.try_send(Control::Model(model.clone())).is_err() {
                return Err("native renderer could not accept the view state");
            }
            s.model = model;
        }
        if s.hwnd != 0 && (!window::owned(s.hwnd, s.token) || !window::placed(s.hwnd, s.band)) {
            return Err("native window no longer owns the exact shell band");
        }
        if !self.popup_only
            && policy::handoff(s.hwnd != 0, s.presenter_ready, self.menu_rect.is_some())
            && !self.pointer_on_strip()
        {
            let hwnd = self.strip.session.as_ref().unwrap().hwnd;
            self.popup_only = true;
            if !self.apply_region() {
                return Err("could not clip WebView to its popup region");
            }
            if !window::cloak(hwnd, false) {
                return Err("DWM could not reveal the native window");
            }
            crate::logging::info(
                "[nex][bar] native opaque strip presented; WebView serves popups only",
            );
        }
        if !popups.is_empty()
            && let Ok(mut queue) = self.pending.lock()
        {
            queue.extend(popups)
        }
        for (hit, edge, foreground) in hits {
            let session = self.strip.session.as_mut().unwrap();
            let (previous_hit, foreground) = if let Some(menu) = session.menu.take() {
                let previous = (Some(menu.hit), menu.return_target());
                menu.close_from_strip();
                previous
            } else {
                (None, foreground)
            };
            let generation = NEXT.fetch_add(1, Ordering::Relaxed);
            session.web_request = generation;
            session.popup_due = None;
            if hit.native_menu() {
                if previous_hit == Some(hit) {
                    continue;
                }
                // Closing the page synchronously in its JS queue precedes all later
                // page opens. The Win32 presenter is clipped back immediately, so
                // it cannot steal input from the independent native menu.
                self.dismiss_popup();
                // Results from a read that started under the prior presenter
                // must not reinstall its click region over this native popup.
                self.pending = Default::default();
                self.pending_read = Default::default();
                self.menu_rect = None;
                if !self.apply_region() {
                    return Err("could not withdraw previous popup");
                }
                let session = self.strip.session.as_mut().unwrap();
                let token = NEXT.fetch_add(1, Ordering::Relaxed);
                let (lease, request) = menu::request(
                    token,
                    session.hwnd,
                    session.band,
                    edge,
                    &session.model,
                    foreground,
                    config.game_mode,
                    config.dock_auto_hide,
                    hit,
                    &self.machine,
                    self.machine_revision,
                    session.sender.clone(),
                    now,
                )
                .ok_or("insufficient work area for native dropdown")?;
                session
                    .control
                    .try_send(Control::OpenMenu(request))
                    .map_err(|_| "could not schedule native dropdown")?;
                session.menu = Some(lease);
                continue;
            }
            if let Some(route) = hit.route() {
                let session = self.strip.session.as_mut().unwrap();
                session.popup_due = Some(now + Duration::from_secs(3));
                let reply = session.sender.clone();
                // route is a Rust enum's fixed identifier, never external input.
                let start = hit.align_start();
                let js = format!(
                    "(()=>{{if(!window.__NEX_BAR_TOGGLE_POPUP__?.('{route}',{{ edge: {edge}, start: {start} }}))return null;const rect=window.__NEX_BAR_POPUP__;window.__NEX_BAR_POPUP__='';return rect}})()"
                );
                if self.page.as_ref().is_none_or(|page| {
                    page.evaluate_script_with_callback(&js, move |v| {
                        let cmd = serde_json::from_str::<String>(&v)
                            .ok()
                            .and_then(|v| presenter_command(&v))
                            .filter(|c| {
                                matches!(
                                    c,
                                    PresenterCommand::Popup(_) | PresenterCommand::PopupClosed
                                )
                            });
                        let _ = reply.send(Reply::Popup(generation, hit, cmd));
                    })
                    .is_err()
                }) {
                    return Err("could not send the popup command to the presenter");
                }
            } else {
                self.dismiss_popup();
                if hit == Hit::Search {
                    super::dispatch_bar_action(&self.actions, BarAction::Search)
                } else if config.update.as_ref().is_some_and(|s| !s.trim().is_empty()) {
                    super::dispatch_bar_action(&self.actions, BarAction::Menu("updates".into()))
                }
            }
        }
        Ok(())
    }
}
pub(in crate::overlay) fn install(cx: &mut gpui::App) {
    if !opted_in() {
        return;
    }
    let (tx, rx) = async_channel::bounded::<Prepare>(1);
    if START.set(tx).is_err() {
        return;
    }
    crate::logging::info("[nex][bar] GPUI opaque preview bridge installed");
    cx.spawn(async move |cx| {
        while let Ok(p) = rx.recv().await {
            let _ = cx.update(|cx| render::start(p, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod gpui_native_bar_tests {
    use super::*;
    #[test]
    fn a_revoked_generation_cannot_dispatch_a_click_or_reveal_a_late_frame() {
        let (tx, rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(false));
        let late = Events { tx, hwnd: 0, alive };
        assert!(late.send(Reply::Hit(Hit::Search, 40, None)).is_err());
        assert!(late.send(Reply::Frame(99)).is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn only_unported_popup_buttons_use_a_page_route() {
        let mut ids = std::collections::HashSet::new();
        for hit in [Hit::Clock] {
            assert!(ids.insert(hit.route().unwrap()));
        }
        for hit in [
            Hit::Menu,
            Hit::Network,
            Hit::Bluetooth,
            Hit::Display,
            Hit::Sound,
        ] {
            assert!(hit.native_menu());
            assert_eq!(hit.route(), None);
        }
        assert_eq!(Hit::Search.route(), None);
        assert_eq!(Hit::Update.route(), None);
    }
}
