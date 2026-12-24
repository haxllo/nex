//! The native strip, typed menu channels and frame transaction share one
//! reservation. Launcher selection never chooses the AppBar renderer.
mod bridge;
mod runtime;
pub(in crate::overlay) use runtime::{ensure_desktop_loop, install};
mod lifetime;
mod owner;
pub(super) use owner::run;
mod acrylic;
pub(in crate::overlay) use acrylic::{acrylic_allowed, acrylic_refusal, set_desktop_acrylic};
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
mod system_tray;
mod window;
use super::{BarConfig, BarWindow};
use crate::overlay::ipc::BarAction;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use window::Band;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Tray,
    Menu,
    Controls,
    Search,
    Network,
    Bluetooth,
    Sound,
    Display,
    Clock,
    PrivacyCamera,
    PrivacyMic,
}
impl Hit {
    fn native_menu(self) -> bool {
        matches!(
            self,
            Self::Menu
                | Self::Tray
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
    material: acrylic::Material,
    surface: u32,
    ink: u32,
    light_surface: bool,
    open: Option<Hit>,
    update: Option<String>,
    clock: Clock,
    wired: bool,
    network: bool,
    muted: bool,
    battery: Option<crate::status::Battery>,
    privacy: crate::status::Privacy,
    mic_output: Option<String>,
    app: Option<String>,
}
impl Model {
    fn capture(config: &BarConfig, machine: &crate::status::Status, clock: Clock) -> Self {
        fn foreground_app() -> Option<String> {
            use std::cell::RefCell;
            use std::time::{Duration, Instant};
            thread_local! {
                static CACHE: RefCell<Option<(Instant, Option<String>)>> = RefCell::new(None);
            }
            CACHE.with(|cell| {
                let now = Instant::now();
                let mut slot = cell.borrow_mut();
                if let Some((at, value)) = slot.as_ref()
                    && now.saturating_duration_since(*at) < Duration::from_secs(1)
                {
                    return value.clone();
                }
                let value = crate::window_list::foreground_app_name();
                *slot = Some((now, value.clone()));
                value
            })
        }
        let colour = super::bar_colour(config);
        let light_surface = super::surface_is_light(colour);
        Self {
            material: acrylic::Material::saved(config.background, !light_surface),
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
            muted: machine.audio.is_some_and(|a| a.muted),
            battery: machine.battery,
            privacy: machine.privacy,
            mic_output: center::mic_output(machine),
            app: foreground_app(),
        }
    }
}
enum Reply {
    LostViewport,
    Frame(isize, Instant),
    Hit(Hit, i32, Option<menu::Foreground>),
    DismissMenu,
    Pong(Instant),
    MenuReady(usize),
    Navigate(usize, u64, center::Page),
    SetLevel(usize, u64, menu_model::Rail, u8),
    MenuDone(usize, u64, Option<menu_model::Choice>),
    AudioAction(usize, u64, menu_model::Choice),
    HomeAction(usize, u64, menu_model::Choice, Option<[i32; 2]>),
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
static NEXT: AtomicUsize = AtomicUsize::new(1);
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
}
impl BarWindow {
    pub(super) fn stop_strip(&mut self) {
        // Invalidate popup actions and the presented strip before giving the
        // reservation back, including when a new band is about to replace it.
        self.strip.session.take();
        self.native_live = false;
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
                            && (m.hit == Hit::Display || m.is_home())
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
                        (m.hit == Hit::Sound || m.is_home())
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
                            (m.hit == Hit::Sound || m.is_home()) && m.token() == t && m.offers(revision, choice)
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
                Reply::HomeAction(t, revision, choice, anchor) => {
                    if let Some(lease) = s.menu.as_mut().filter(|m| {
                        m.token() == t && m.offers(revision, choice)
                    }) {
                        match choice {
                            menu_model::Choice::Tray(slot, context) => {
                                if context == anchor.is_some() && let Some(session) = lease.tray.as_mut() {
                                    session.act(slot, anchor);
                                }
                            }
                            menu_model::Choice::Overflow(slot) => {
                                if let Some(session) = lease.tray.as_mut() {session.act(slot,None);}
                            }
                            menu_model::Choice::Radio { panel, on } => {
                                if let Some(r) = menu_model::radio_action(panel,panel,on,lease.radio_receipt(panel),&self.machine) {
                                    crate::status::set_checked_radio(r,on);
                                }
                            }
                            menu_model::Choice::DockAutoHide(on) if (lease.is_home() || lease.hit == Hit::Display) && on != config.dock_auto_hide => {
                                super::dispatch_bar_action(&self.actions,BarAction::DockAutoHide(on));
                            }
                            menu_model::Choice::Nex("game-mode") if lease.game_toggle(config.game_mode) => {
                                super::dispatch_bar_action(&self.actions,BarAction::Menu("game-mode".into()));
                            }
                            menu_model::Choice::Media(button) => {
                                if let Some(key)=lease.media_key() {
                                    use crate::media::Transport;
                                    let intent=match button {
                                        center::MediaButton::Previous=>Transport::Previous,
                                        center::MediaButton::PlayPause=>Transport::Toggle,
                                        center::MediaButton::Next=>Transport::Next,
                                    };
                                    let _ = self.actions.send(crate::overlay::model::OverlayEvent::MediaTransportFor(key.to_owned(),intent));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Reply::MenuDone(t, revision, choice) => {
                    if s.menu.as_ref().is_some_and(|m| m.token() == t) {
                        let Some(lease) = s.menu.take() else { continue };
                        // A Calendar refresh cannot redirect this fixed Settings
                        // URI; it should not swallow a click while access loads.
                        let settings = lease.hit == Hit::Clock && matches!(choice,
                            Some(menu_model::Choice::Windows(Hit::Clock) | menu_model::Choice::NotificationAccess | menu_model::Choice::DateTimeSettings));
                        if !settings && choice.is_some_and(|c| !lease.offers(revision, c))
                        {
                            continue;
                        }
                        if lease.revision != revision && !settings {
                            continue;
                        }
                        match choice {
                            Some(menu_model::Choice::RestoreTaskbar) if lease.hit == Hit::Tray && crate::overlay::taskbar::primary_hidden() => {
                                let _ = self.actions.send(crate::overlay::model::OverlayEvent::RestoreWindowsTaskbar);
                            }
                            Some(menu_model::Choice::Quick(action)) => {
                                use center::QuickAction;
                                match action {
                                    QuickAction::Settings=>super::dispatch_bar_action(&self.actions,BarAction::Settings),
                                    QuickAction::AvailableNetworks => super::open_system_settings("ms-availablenetworks:", "available networks"),
                                    QuickAction::MicrophonePrivacy => super::open_system_settings("ms-settings:privacy-microphone", "microphone privacy"),
                                    QuickAction::AdvancedDisplay => super::open_system_settings("ms-settings:display-advanced", "advanced display"),
                                    QuickAction::Snip => super::open_system_settings("ms-screenclip:", "screen snip"),
                                    QuickAction::Calculator => super::open_system_settings("calculator:", "calculator"),
                                    QuickAction::Clock => super::open_system_settings("ms-clock:", "clock"),
                                    QuickAction::Focus=>super::open_system_settings("ms-settings:quiethours","focus"),
                                    QuickAction::NightLight=>super::open_system_settings("ms-settings:nightlight","night light"),
                                    QuickAction::Cast=>center::open_shell_shortcut(b'K' as u16,"ms-settings:display","cast"),
                                    QuickAction::TaskView=>center::open_shell_shortcut(0x09,"ms-settings:multitasking","task view"),
                                    QuickAction::VolumeMixer=>super::open_system_settings("ms-settings:apps-volume","volume mixer"),
                                    QuickAction::Power=>super::open_system_settings("ms-settings:powersleep","power"),
                                }
                            }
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
                            Some(menu_model::Choice::NotificationAccess) if lease.hit == Hit::Clock => {
                                super::open_system_settings("ms-settings:privacy-notifications", "notification privacy");
                            }
                            Some(menu_model::Choice::DateTimeSettings) if lease.hit == Hit::Clock => {
                                super::open_system_settings("ms-settings:dateandtime", "date and time");
                            }
                            Some(menu_model::Choice::WifiSettings) if lease.hit == Hit::Network => {
                                super::open_system_settings("ms-settings:network-wifi", "Wi-Fi");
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
                                Hit::Network => super::open_system_settings("ms-settings:network-status", "network"),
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
                Reply::DismissMenu => {
                    if let Some(menu) = s.menu.take() {
                        menu.close_from_strip();
                    }
                }
            }
        }
        if s.control.is_closed() {
            return Err("native window or its control channel closed");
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
        if now >= s.next_ping {
            s.next_ping = now + Duration::from_secs(2);
            if s.control.try_send(Control::Ping).is_err() {
                return Err("native renderer heartbeat could not be queued");
            }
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
        for (hit, edge, foreground) in hits {
            let session = &mut *s;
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
            if hit == Hit::Search {
                super::dispatch_bar_action(&self.actions, BarAction::Search)
            } else if hit == Hit::PrivacyCamera {
                super::open_system_settings("ms-settings:privacy-webcam", "privacy");
            } else if hit == Hit::PrivacyMic {
                super::open_system_settings("ms-settings:privacy-microphone", "privacy");
            }
        }
        Ok(())
    }
}
#[cfg(test)]
pub(in crate::overlay) fn test_home_sheets(w:i32,h:i32,dpi:u32)->Option<[crate::overlay::refraction::live::Sheet;crate::overlay::refraction::live::MAX_SHEETS]> {
    center::home_tiles(w,h,dpi).map(|tiles|tiles.map(|t|crate::overlay::refraction::live::Sheet {
        x:t.x,y:t.y,w:t.w,h:t.h,radius_dip:t.radius,
    }))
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
        assert!(!Hit::Search.native_menu());
    }
}
