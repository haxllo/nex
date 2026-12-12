//! Opt-in opaque renderer. BarWindow remains the only AppBar owner throughout.
//! Six GPUI dropdowns share this bridge. Only the mixed preview owns a fallback page.
mod lifetime;
mod owner;
pub(super) use owner::run_page_free;
mod calendar;
mod center;
mod clock;
mod level_policy;
mod menu;
mod menu_model;
mod menu_policy;
mod policy;
mod render;
mod sound;
mod window;
use super::{BarConfig, BarWindow};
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
    Controls,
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
            Self::Menu
                | Self::Controls
                | Self::Network
                | Self::Bluetooth
                | Self::Display
                | Self::Sound
                | Self::Clock
        )
    }
    fn align_start(self) -> bool {
        matches!(self, Self::Menu | Self::Sound | Self::Display)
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
    control_center: bool,
    mic_output: Option<String>,
}
impl Model {
    fn capture(
        config: &BarConfig,
        machine: &crate::status::Status,
        clock: Clock,
        control_center: bool,
    ) -> Self {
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
            control_center,
            mic_output: center::mic_output(machine),
        }
    }
}
enum Reply {
    UnsupportedLayout,
    LostViewport,
    Frame(isize, Instant),
    Hit(Hit, i32, Option<menu::Foreground>),
    Pong(Instant),
    MenuReady(usize),
    Navigate(usize, u64, center::Page),
    SetLevel(usize, u64, menu_model::Rail, u8),
    MenuDone(usize, u64, Option<menu_model::Choice>),
    AudioAction(usize, u64, menu_model::Choice),
    NotificationAction(usize, u64, menu_model::Choice),
    MenuFailed(usize),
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
pub(in crate::overlay) fn page_free_requested() -> bool {
    super::page_free_flag() && crate::overlay::gpui_host::requested_only()
}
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
    next_clock: Instant,
    menu: Option<menu::Lease>,
    last_ui: Instant,
    started: Instant,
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
        let was_live = self.native_live;
        // Revoke the click generation and cloak native *before* returning the edge
        // to the WebView. Never briefly expose two independently live input owners.
        self.strip.session.take();
        self.native_live = false;
        if was_live && self.page.is_some() {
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
        if self.strip.session.is_none()
            && (self.menu_rect.is_some() || self.strip.retry.is_some_and(|t| now < t))
        {
            return;
        }
        if let Err(reason) = self.advance_strip(config, now, band, start) {
            crate::logging::warn(&format!("[nex][bar] GPUI preview fallback: {reason}"));
            self.stop_strip();
            self.strip.retry = Some(now + Duration::from_secs(20));
        }
    }

    fn advance_strip(
        &mut self,
        config: &BarConfig,
        now: Instant,
        band: Band,
        start: &async_channel::Sender<Prepare>,
    ) -> Result<(), &'static str> {
        if self.strip.session.is_none() {
            let (tx, events) = mpsc::channel();
            let (control, rx) = async_channel::bounded(6);
            let alive = Arc::new(AtomicBool::new(true));
            let (clock, next_clock) = clock::read(now);
            let model = Model::capture(config, &self.machine, clock.clone(), self.page.is_none());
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
                return Err("prepare queue unavailable");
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
                next_ping: now,
                menu: None,
                last_ui: now,
                started: now,
            });
        }
        self.poll_strip(config, now)
    }
    fn poll_strip(&mut self, config: &BarConfig, now: Instant) -> Result<(), &'static str> {
        let s = self.strip.session.as_mut().ok_or("session missing")?;
        let mut hits = Vec::new();
        while let Ok(reply) = s.events.try_recv() {
            match reply {
                Reply::LostViewport => return Err("native renderer lost the client band"),
                Reply::UnsupportedLayout => return Err("native controls do not fit in the band"),
                Reply::Frame(h, painted) => {
                    s.hwnd = h;
                    s.last_ui = painted
                }
                Reply::Pong(stamp) => s.last_ui = stamp,
                Reply::MenuReady(t) => {
                    if let Some(menu) = s.menu.as_mut().filter(|m| m.token() == t) {
                        menu.due = None;
                    }
                }
                Reply::Navigate(token, revision, dest) => {
                    if let Some(menu) = s.menu.as_mut().filter(|m| m.token() == token) {
                        menu.navigate(revision, dest);
                    }
                }
                Reply::SetLevel(token, revision, menu_model::Rail::Brightness, value) => {
                    if let Some(menu) = s.menu.as_ref().filter(|m| {
                        m.token() == token
                            && m.hit == Hit::Display
                            && m.offers(
                                revision,
                                menu_model::Choice::Level(menu_model::Rail::Brightness),
                            )
                    }) && menu.brightness_token == self.machine.brightness_generation
                        && self.machine.brightness.is_some()
                    {
                        self.brightness
                            .set(self.hwnd.0 as _, menu.brightness_token, value);
                    }
                }
                Reply::SetLevel(t, revision, rail, value) => {
                    if let Some(lease) = s.menu.as_ref().filter(|m| {
                        m.hit == Hit::Sound
                            && m.token() == t
                            && m.offers(revision, menu_model::Choice::Level(rail))
                    }) && let Some(action) = lease.sound.as_ref().and_then(|b| {
                        b.change(
                            &self.machine,
                            rail,
                            crate::audio_mixer::intent::Change::Level(value),
                        )
                    }) {
                        crate::status::apply_checked_audio(action);
                    }
                }
                Reply::NotificationAction(t, revision, choice) => {
                    if let Some(menu) = s.menu.as_mut().filter(|m| {
                        m.hit == Hit::Clock
                            && m.token() == t
                            && m.revision == revision
                            && m.due.is_none()
                    }) && let Some(calendar) = &mut menu.calendar
                    {
                        calendar.remove(choice);
                    }
                }
                Reply::AudioAction(t, revision, choice) => {
                    if let Some(binding) = s
                        .menu
                        .as_ref()
                        .filter(|m| {
                            m.hit == Hit::Sound && m.token() == t && m.offers(revision, choice)
                        })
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
                        // A Calendar refresh cannot redirect this fixed Settings
                        // URI; it should not swallow a click while access loads.
                        let settings = lease.hit == Hit::Clock
                            && choice == Some(menu_model::Choice::Windows(Hit::Clock));
                        if lease.root() == Hit::Controls
                            && choice.is_some_and(|c| !lease.offers(revision, c))
                        {
                            continue;
                        }
                        if lease.revision != revision && !settings {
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
                                Hit::Clock => super::open_system_settings(
                                    "ms-settings:notifications",
                                    "notification",
                                ),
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
                Reply::Hit(hit, edge, fg) if self.native_live => hits.push((hit, edge, fg)),
                Reply::Hit(..) => {}
            }
        }
        if s.control.is_closed() {
            return Err("native window or its control channel closed before handoff");
        }
        if now.saturating_duration_since(s.last_ui) >= lifetime::HEARTBEAT {
            return Err("native renderer did not answer its heartbeat");
        }
        if s.menu
            .as_ref()
            .and_then(|m| m.due)
            .is_some_and(|t| now >= t)
        {
            return Err("native dropdown failed to present a correctly sized frame");
        }
        if !self.native_live && now.duration_since(s.started) > Duration::from_secs(12) {
            return Err(if s.hwnd == 0 {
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
        if now >= s.next_clock {
            (s.clock, s.next_clock) = clock::read(now);
        }
        let mut model = Model::capture(config, &self.machine, s.clock.clone(), self.page.is_none());
        if s.menu
            .as_ref()
            .is_some_and(|menu| menu.changed(&model, config.game_mode))
        {
            if let Some(old) = s.menu.take() {
                old.close_from_strip();
            }
        }
        // A popup can close independently through Escape, focus or a command.
        if let Some(menu) = s.menu.as_mut() {
            menu.refresh(
                config.game_mode,
                config.dock_auto_hide,
                &self.machine,
                self.machine_revision,
            )?;
        }
        model.open = s.menu.as_ref().map(menu::Lease::root);
        if s.model != model {
            if s.control.try_send(Control::Model(model.clone())).is_err() {
                return Err("native renderer could not accept the view state");
            }
            s.model = model;
        }
        if s.hwnd != 0 && (!window::owned(s.hwnd, s.token) || !window::placed(s.hwnd, s.band)) {
            return Err("native window no longer owns the exact shell band");
        }
        // Only the mixed preview switches from a visible legacy surface.
        // The page-free path verifies the Shell's final band before revealing.
        if self.page.is_some()
            && !self.native_live
            && s.hwnd != 0
            && self.menu_rect.is_none()
            && !self.pointer_on_strip()
        {
            let hwnd = self.strip.session.as_ref().unwrap().hwnd;
            self.native_live = true;
            if !self.apply_region() {
                return Err("could not clip WebView to its popup region");
            }
            if !window::cloak(hwnd, false) {
                return Err("DWM could not reveal the native window");
            }
            crate::logging::info("[nex][bar] native opaque strip presented; six native dropdowns");
        }
        for (hit, edge, foreground) in hits {
            let session = self.strip.session.as_mut().unwrap();
            let (previous_hit, foreground) = if let Some(menu) = session.menu.take() {
                let previous = (Some(menu.root()), menu.return_target());
                menu.close_from_strip();
                previous
            } else {
                (None, foreground)
            };
            if hit.native_menu() {
                if previous_hit == Some(hit) {
                    continue;
                }
                if self.page.is_some() {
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
            if self.page.is_some() {
                self.dismiss_popup();
            }
            if hit == Hit::Search {
                super::dispatch_bar_action(&self.actions, BarAction::Search)
            } else if hit == Hit::Update
                && config.update.as_ref().is_some_and(|s| !s.trim().is_empty())
            {
                super::dispatch_bar_action(&self.actions, BarAction::Menu("updates".into()))
            }
        }
        Ok(())
    }
}
pub(in crate::overlay) fn install(cx: &mut gpui::App) {
    if !opted_in() && !page_free_requested() {
        return;
    }
    let (tx, rx) = async_channel::bounded::<Prepare>(1);
    if START.set(tx).is_err() {
        return;
    }
    crate::logging::info(if page_free_requested() {
        "[nex][bar] page-free GPUI AppBar bridge installed"
    } else {
        "[nex][bar] GPUI opaque preview bridge installed"
    });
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
        assert!(late.send(Reply::Frame(99, Instant::now())).is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn all_six_popups_are_native_and_direct_commands_are_not_menus() {
        for hit in [
            Hit::Menu,
            Hit::Network,
            Hit::Bluetooth,
            Hit::Display,
            Hit::Sound,
            Hit::Clock,
        ] {
            assert!(hit.native_menu());
        }
        assert!(!Hit::Clock.align_start());
        assert!(!Hit::Search.native_menu() && !Hit::Update.native_menu());
    }
}
