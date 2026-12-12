//! Opt-in native strip renderer. BarWindow remains the only AppBar owner throughout.
//! The fallback keeps painting until *both* the GPUI strip and popup presenter answer.
mod material;
mod policy;
mod render;
mod window;
use super::{BarConfig, BarWindow, PresenterCommand, presenter_command};
use crate::overlay::ipc::BarAction;
use material::StripMaterial;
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
    fn align_start(self) -> bool {
        matches!(self, Self::Menu | Self::Sound | Self::Display)
    }
    fn route(self) -> Option<&'static str> {
        Some(match self {
            Self::Menu => "bar-menu",
            Self::Network => "bar-network",
            Self::Bluetooth => "bar-bluetooth",
            Self::Sound => "bar-sound",
            Self::Display => "bar-cc",
            Self::Clock => "bar-clock-button",
            Self::Search | Self::Update => return None,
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
    BackdropUnavailable,
    BackdropFrame(isize),
    Frame(isize),
    Hit(Hit, i32),
    Pong,
    Page(Option<Clock>),
    Popup(Hit, Option<PresenterCommand>),
}
enum Control {
    Model(Model),
    Ping,
    ShowBackdrop,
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
    material: StripMaterial,
    token: usize,
    band: Band,
    model: Model,
    alive: Arc<AtomicBool>,
    events: Events,
    control: async_channel::Receiver<Control>,
}
static START: OnceLock<async_channel::Sender<Prepare>> = OnceLock::new();
static NEXT: AtomicUsize = AtomicUsize::new(1);
struct Session {
    material: StripMaterial,
    park: Option<crate::overlay::refraction::bar_plane::Park>,
    park_started: Option<Instant>,
    backdrop_sent: bool,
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
    popup_due: Option<Instant>,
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
#[derive(Clone, Copy)]
struct PopupBackdrop {
    dark: bool,
    verified: bool,
    next_probe: Instant,
}

#[derive(Default)]
pub(super) struct Controller {
    session: Option<Session>,
    retry: Option<Instant>,
    // State belongs to the clipped popup presenter, never the GPUI strip HWND.
    popup_backdrop: Option<PopupBackdrop>,
    last_gate: Option<&'static str>,
}
impl BarWindow {
    /// DWM covers the complete client area, so only arm it while the existing
    /// presenter owns an open, rounded popup region *and no strip pixels*.
    /// Prepare/verify before allowing WebView2 to paint a translucent face.
    pub(super) fn sync_popup_backdrop(&mut self, shown: bool, config: &BarConfig) -> bool {
        let now = Instant::now();
        let wanted = (shown && self.popup_only && self.menu_rect.is_some())
            .then(|| material::mode(config))
            .flatten();
        let Some(StripMaterial::SystemAcrylic { dark }) = wanted else {
            return self.reset_popup_backdrop();
        };
        let previous = self.strip.popup_backdrop;
        if previous.is_some_and(|p| p.dark == dark && now < p.next_probe) {
            return false;
        }
        let h = self.hwnd.0 as isize;
        let active = (previous.is_some_and(|p| p.dark == dark && p.verified)
            && window::popup_acrylic_matches(h, dark))
            || window::set_popup_acrylic(h, dark);
        if !active {
            // Also undo a partial installation (frame extended but no backdrop).
            window::clear_popup_acrylic(h);
        }
        self.strip.popup_backdrop = Some(PopupBackdrop {
            dark,
            verified: active,
            next_probe: now + Duration::from_secs(2),
        });
        if active && !previous.is_some_and(|p| p.dark == dark && p.verified) {
            crate::logging::info("[nex][bar] system acrylic on clipped popup presenter");
        }
        active != previous.is_some_and(|p| p.verified)
    }
    pub(super) fn popup_acrylic_live(&self) -> bool {
        self.strip.popup_backdrop.is_some_and(|p| p.verified)
    }
    fn reset_popup_backdrop(&mut self) -> bool {
        if let Some(previous) = self.strip.popup_backdrop.take() {
            window::clear_popup_acrylic(self.hwnd.0 as _);
            return previous.verified;
        }
        false
    }
    pub(super) fn lens_controls(&self) -> Option<windows::Win32::Foundation::HWND> {
        self.strip
            .session
            .as_ref()
            .filter(|s| s.material == StripMaterial::LiquidGlass && window::owned(s.hwnd, s.token))
            .map(|s| windows::Win32::Foundation::HWND(s.hwnd as _))
    }
    pub(super) fn stop_strip(&mut self) {
        let was_live = self.popup_only;
        self.reset_popup_backdrop();
        // Revoke the click generation and cloak native *before* returning the edge
        // to the WebView. Never briefly expose two independently live input owners.
        self.strip.session.take();
        self.popup_only = false;
        if was_live {
            if let Some(page) = self.page.as_ref() {
                // Already queued evaluations run first, then the old session is
                // closed and its parked clicks are discarded, not replayed on fallback.
                let _=page.evaluate_script("delete document.documentElement.dataset.popupOnly;document.documentElement.dataset.popupAcrylic='false';window.__NEX_BAR_CLOSE_POPUP__?.();window.__NEX_BAR_POPUP__='';window.__NEX_BAR_CMD__='';");
            }
            self.menu_rect = None;
            let _ = self.apply_region();
            self.pending = Default::default();
            self.pending_read = Default::default();
            crate::logging::info("[nex][bar] WebView strip restored");
        }
    }
    pub(super) fn drive_strip(&mut self, shown: bool, config: &BarConfig) {
        if !material::enabled() {
            return;
        }
        let start = START.get();
        let material =
            material::strip_mode(config, self.host_lens.ready(), self.host_lens.failed());
        let band = if shown && material.is_some() {
            window::from_host(self.hwnd.0 as _)
        } else {
            None
        };
        let gate = if !shown {
            None
        } else if material.is_none() {
            Some("selected material does not have an enabled native preview")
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
            .is_some_and(|s| Some(s.band) != band || Some(s.material) != material)
        {
            self.stop_strip();
        }
        let (Some(start), Some(band), Some(material)) = (start, band, material) else {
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
            let model = Model::capture(config, &self.machine, Clock::default());
            let sender = Events {
                tx,
                hwnd: self.hwnd.0 as _,
                alive: alive.clone(),
            };
            let token = NEXT.fetch_add(1, Ordering::Relaxed);
            let prep = Prepare {
                material,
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
                material,
                park: None,
                park_started: None,
                backdrop_sent: false,
                token,
                band,
                alive,
                events,
                sender,
                control,
                hwnd: 0,
                model,
                clock: Clock::default(),
                next_ping: now,
                next_page: now,
                popup_due: None,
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
        let clean_lens = self.host_lens.ready();
        let can_handoff = !self.popup_only && !self.pointer_on_strip();
        let s = self.strip.session.as_mut().ok_or("session missing")?;
        if s.material == StripMaterial::LiquidGlass && !clean_lens {
            return Err("clean compositor lens is unavailable");
        }
        let mut hits = Vec::new();
        let mut popups = Vec::new();
        while let Ok(reply) = s.events.try_recv() {
            match reply {
                Reply::UnsupportedLayout => return Err("native controls do not fit in the band"),
                Reply::BackdropUnavailable => {
                    crate::logging::info(
                        "[nex][bar] native material unavailable; retaining WebView",
                    );
                    return Err(
                        "material frame was unavailable or did not match its native window",
                    );
                }
                Reply::BackdropFrame(h) => {
                    if !s.backdrop_sent || h != s.hwnd || !window::owned(h, s.token) {
                        return Err(
                            "material frame was unavailable or did not match its native window",
                        );
                    }
                    s.park_started = None;
                    s.last_ui = now;
                    crate::logging::info(if s.material == StripMaterial::LiquidGlass {
                        "[nex][bar] native compositor lens frame; WebView serves popups only"
                    } else {
                        "[nex][bar] native system acrylic frame; WebView serves popups only"
                    });
                }
                Reply::Frame(h) => {
                    s.hwnd = h;
                    s.last_ui = now
                }
                Reply::Pong => s.last_ui = now,
                Reply::Page(Some(clock)) => {
                    s.clock = clock;
                    s.last_page = now;
                    s.probe_pending = false
                }
                Reply::Page(None) => {
                    s.probe_pending = false;
                    if self.popup_only {
                        return Err("popup presenter stopped returning a valid clock");
                    }
                }
                Reply::Hit(hit, edge) if self.popup_only => hits.push((hit, edge)),
                Reply::Hit(_, _) => {}
                Reply::Popup(hit, Some(cmd)) if self.popup_only => {
                    s.popup_due = None;
                    s.last_popup = matches!(cmd, PresenterCommand::Popup(_)).then_some(hit);
                    popups.push(cmd)
                }
                Reply::Popup(_, None) => return Err("popup presenter returned no valid rectangle"),
                Reply::Popup(_, _) => {}
            }
        }
        if s.park_started
            .is_some_and(|t| now.duration_since(t) > Duration::from_secs(4))
        {
            return Err("native acrylic backdrop did not complete handoff");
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
        if s.popup_due.is_some_and(|at| now >= at) {
            return Err("popup presenter did not acknowledge the click");
        }
        if !self.popup_only && now.duration_since(s.started) > Duration::from_secs(12) {
            return Err(if s.clock.time.is_empty() {
                "handoff timed out waiting for popup presenter clock"
            } else if s.hwnd == 0 {
                "handoff timed out waiting for first correctly sized native frame"
            } else {
                "handoff timed out waiting for an idle strip"
            });
        }
        if now >= s.next_ping {
            if let StripMaterial::SystemAcrylic { dark } = s.material
                && s.hwnd != 0
                && (!window::owned(s.hwnd, s.token) || !window::acrylic_active(s.hwnd, dark))
            {
                return Err("native acrylic backdrop handoff unavailable");
            }
            s.next_ping = now + Duration::from_secs(2);
            if s.control.try_send(Control::Ping).is_err() {
                return Err("native renderer heartbeat could not be queued");
            }
        }
        if now >= s.next_page && !s.probe_pending {
            let seconds = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let delay = if s.clock.time.is_empty() {
                1
            } else {
                (60 - seconds % 60).min(18)
            };
            s.next_page = now + Duration::from_secs(delay);
            let reply = s.sender.clone();
            // Localized date/time are already formatted by the retained page.
            // Neither private notification contents nor device identifiers cross to GPUI.
            const JS: &str = "(()=>typeof window.__NEX_BAR_TOGGLE_POPUP__==='function'?window.__NEX_BAR_CLOCK__?.():null)()";
            if self.page.as_ref().is_none_or(|page| {
                page.evaluate_script_with_callback(JS, move |v| {
                    let clock = serde_json::from_str::<[String; 2]>(&v)
                        .ok()
                        .filter(|[d, t]| {
                            !d.is_empty()
                                && !t.is_empty()
                                && t != "--:--"
                                && d.len() <= 128
                                && t.len() <= 64
                        })
                        .map(|[date, time]| Clock { date, time });
                    let _ = reply.send(Reply::Page(clock));
                })
                .is_err()
            }) {
                return Err("could not send the clock probe to the popup presenter");
            }
            s.probe_pending = true;
        }
        let mut model = Model::capture(config, &self.machine, s.clock.clone());
        // Escape, an outside click or a panel command can dismiss without
        // clicking the strip again. The applied host region is authoritative.
        model.open = self.menu_rect.as_ref().and(s.last_popup);
        if s.model != model {
            if s.control.try_send(Control::Model(model.clone())).is_err() {
                return Err("native renderer could not accept the view state");
            }
            s.model = model;
        }
        if s.hwnd != 0 && (!window::owned(s.hwnd, s.token) || !window::placed(s.hwnd, s.band)) {
            return Err("native window no longer owns the exact shell band");
        }
        if can_handoff
            && policy::handoff(
                s.hwnd != 0,
                !s.clock.time.is_empty(),
                self.menu_rect.is_some(),
            )
        {
            if let StripMaterial::SystemAcrylic { dark } = s.material {
                if !window::acrylic_active(s.hwnd, dark) {
                    return Err("native acrylic backdrop handoff unavailable");
                }
                // Handoff starts on a fully painted opaque GPUI frame. The
                // retained browser and legacy worker never leave an empty bar
                // underneath the transition.
                let Some(park) = crate::overlay::refraction::bar_plane::Park::request(s.token)
                else {
                    return Err("native acrylic backdrop handoff unavailable");
                };
                s.park = Some(park);
                s.park_started = Some(now);
            }
            let hwnd = s.hwnd;
            if s.material == StripMaterial::LiquidGlass
                && !self
                    .host_lens
                    .order_for(self.hwnd, Some(windows::Win32::Foundation::HWND(hwnd as _)))
            {
                return Err("material could not complete its native handoff");
            }
            let opaque = s.material == StripMaterial::Opaque;
            self.popup_only = true;
            if !self.apply_region() {
                return Err("could not clip WebView to its popup region");
            }
            if !window::cloak(hwnd, false) {
                return Err("DWM could not reveal the native window");
            }
            if let Some(page) = &self.page {
                let _ = page.evaluate_script("document.documentElement.dataset.popupOnly='true'");
            }
            if opaque {
                crate::logging::info(
                    if config.background == crate::config::PanelBackground::Glass {
                        "[nex][bar] native solid Glass fallback presented; WebView serves popups only"
                    } else {
                        "[nex][bar] native opaque strip presented; WebView serves popups only"
                    },
                );
            }
        }
        if let Some(s) = self.strip.session.as_mut()
            && self.popup_only
            && !s.backdrop_sent
        {
            if (s.material == StripMaterial::LiquidGlass && clean_lens)
                || s.park.as_ref().is_some_and(|park| park.ready())
            {
                if s.control.try_send(Control::ShowBackdrop).is_err() {
                    return Err("native acrylic backdrop handoff unavailable");
                }
                s.backdrop_sent = true;
            }
        }
        if !popups.is_empty()
            && let Ok(mut queue) = self.pending.lock()
        {
            queue.extend(popups)
        }
        for (hit, edge) in hits {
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
                                matches!(c, PresenterCommand::Popup(_) | PresenterCommand::PopupClosed)
                            });
                        let _ = reply.send(Reply::Popup(hit, cmd));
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
    if !material::enabled() {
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
        assert!(late.send(Reply::Hit(Hit::Search, 40)).is_err());
        assert!(late.send(Reply::Frame(99)).is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn every_popup_button_routes_to_a_distinct_presenter_and_host_actions_do_not() {
        let mut ids = std::collections::HashSet::new();
        for hit in [
            Hit::Menu,
            Hit::Network,
            Hit::Bluetooth,
            Hit::Sound,
            Hit::Display,
            Hit::Clock,
        ] {
            assert!(ids.insert(hit.route().unwrap()));
        }
        assert_eq!(Hit::Search.route(), None);
        assert_eq!(Hit::Update.route(), None);
    }
}
