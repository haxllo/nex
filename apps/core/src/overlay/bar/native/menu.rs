//! The Nex dropdown has its own bounded GPUI window. Opening it is explicit:
//! the strip itself never activates, and pixels outside the menu still belong
//! to the underlying app. No browser, shell reservation or global key hook here.
use super::{
    Band, Events, Hit, Reply,
    acrylic::Material,
    center::{self, Page},
    menu_model::{self, Choice, Panel, Rail},
    menu_policy::{self, Rect},
    window as win,
};
use crate::config::PanelBackground;
use crate::overlay::{
    gpui_acrylic::{Client, Layout, Surface},
    gpui_host::motion,
    gpui_theme::{InkTransition, LauncherType, Theme, ThemeMode},
    tray,
};
use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow},
};

// Keep the identity of the foreground window that received input immediately
// before the strip click. Never resume a recycled HWND or steal focus on blur.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Foreground {
    hwnd: isize,
    thread: u32,
    process: u32,
}
impl Foreground {
    fn for_hwnd(hwnd: isize) -> Option<Self> {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd as _, &mut process) };
        (hwnd != 0 && process != 0 && thread != 0).then_some(Self {
            hwnd,
            thread,
            process,
        })
    }
    pub(super) fn current() -> Option<Self> {
        Self::for_hwnd(unsafe { GetForegroundWindow() as _ })
    }
    fn valid(self) -> bool {
        Self::for_hwnd(self.hwnd) == Some(self)
    }
}

pub(super) fn allowed(id: &str, game_mode: bool) -> bool {
    tray::menu_entries(game_mode)
        .iter()
        .any(|r| (r.on_bar || r.id == "open") && r.id == id)
}

struct Lifetime {
    token: usize,
    live: AtomicBool,
    hwnd: AtomicIsize,
}
impl Lifetime {
    fn revoke(&self) {
        self.live.store(false, Ordering::Release);
        win::withdraw(self.hwnd.load(Ordering::Acquire), self.token);
    }
}
struct View {
    // Choice::Device and Rail::Session carry slots, not OS identities.
    // A fresh slot occupant must require a new keyboard selection.
    bindings_changed: bool,
    revision: u64,
    page: Option<Page>,
    panel: Panel,
}

pub(super) struct Lease {
    pub(super) tray: Option<super::system_tray::Session>,
    lifetime: Arc<Lifetime>,
    close: async_channel::Sender<View>,
    page: Option<Page>,
    pending: Option<Page>,
    history: Vec<Page>,
    game_sent: Option<Instant>,
    pub(super) hit: Hit,
    anchor: Hit,
    pub(super) revision: u64,
    sample_revision: u64,
    pub(super) radio_id: Option<String>,
    home_radios: [Option<String>; 2],
    home_media: center::HomeMedia,
    pub(super) brightness_token: u64,
    pub(super) sound: Option<super::sound::Binding>,
    pub(super) calendar: Option<super::calendar::Subscription>,
    last_dock_auto_hide: bool,
    projected: Panel,
    pub(super) due: Option<Instant>,
    previous: Option<Foreground>,
    palette: (u32, bool, Material),
}
impl Lease {
    pub(super) fn root(&self) -> Hit {
        self.anchor
    }

    pub(super) fn is_home(&self) -> bool {
        self.page == Some(Page::Home)
    }
    pub(super) fn radio_receipt(&self, hit: Hit) -> Option<&str> {
        if self.is_home() {
            match hit {
                Hit::Network => self.home_radios[0].as_deref(),
                Hit::Bluetooth => self.home_radios[1].as_deref(),
                _ => None,
            }
        } else if self.hit == hit {
            self.radio_id.as_deref()
        } else {
            None
        }
    }
    pub(super) fn media_key(&self) -> Option<&str> {
        (matches!(self.page, Some(Page::Home | Page::Playing)) && !self.home_media.key.is_empty())
            .then_some(self.home_media.key.as_str())
    }

    pub(super) fn offers(&self, revision: u64, choice: Choice) -> bool {
        let choice = match choice {
            Choice::Tray(slot, true) => Choice::Tray(slot, false),
            other => other,
        };
        self.due.is_none()
            && self.pending.is_none()
            && self.revision == revision
            && self
                .projected
                .rows
                .iter()
                .any(|row| row.choice == Some(choice))
    }

    pub(super) fn game_toggle(&mut self, actual: bool) -> bool {
        if self.hit != Hit::Menu
            || self.palette.1 != actual
            || self
                .game_sent
                .is_some_and(|sent| sent.elapsed() < Duration::from_secs(2))
        {
            return false;
        }
        self.game_sent = Some(Instant::now());
        true
    }

    pub(super) fn navigate(&mut self, revision: u64, dest: Page) {
        if self.page.is_some() && self.offers(revision, Choice::Navigate(dest)) {
            self.pending = Some(dest);
        }
    }

    pub(super) fn refresh(
        &mut self,
        game: bool,
        dock_auto_hide: bool,
        machine: &crate::status::Status,
        revision: u64,
    ) -> Result<(), &'static str> {
        if let Some(session) = self.tray.as_mut() {
            if self.due.is_none()
                && let Some(panel) = session.poll().cloned()
            {
                let next = self.revision.wrapping_add(1);
                match self.close.try_send(View {
                    bindings_changed: false,
                    revision: next,
                    page: None,
                    panel: panel.clone(),
                }) {
                    Ok(()) => {
                        self.revision = next;
                        self.projected = panel;
                        session.published();
                    }
                    Err(async_channel::TrySendError::Closed(_)) => {
                        return Err("System tray closed");
                    }
                    Err(async_channel::TrySendError::Full(_)) => {}
                }
            }
            return Ok(());
        }
        if let Some(feed) = self.calendar.as_mut() {
            if self.due.is_none()
                && let Some(panel) = feed.refresh()
            {
                let next = self.revision.wrapping_add(1);
                match self.close.try_send(View {
                    bindings_changed: false,
                    revision: next,
                    page: None,
                    panel,
                }) {
                    Ok(()) => {
                        feed.published();
                        self.revision = next;
                    }
                    Err(async_channel::TrySendError::Full(_)) => {}
                    Err(async_channel::TrySendError::Closed(_)) => {
                        return Err("Calendar channel closed");
                    }
                }
            }
            return Ok(());
        }
        let next_page = self.pending.or(self.page);
        let home = next_page == Some(Page::Home);
        let media = if matches!(next_page, Some(Page::Home | Page::Playing)) {
            center::media()
        } else {
            center::HomeMedia::default()
        };
        if self.hit == Hit::Menu {
            if self.palette.1 == game {
                return Ok(());
            }
            let mut panel = self.projected.clone();
            if let Some(row) = panel
                .rows
                .iter_mut()
                .find(|r| r.choice == Some(Choice::Nex("game-mode")))
            {
                row.checked = game;
            }
            let next = self.revision.wrapping_add(1);
            match self.close.try_send(View {
                bindings_changed: false,
                revision: next,
                page: None,
                panel: panel.clone(),
            }) {
                Ok(()) => {
                    self.palette.1 = game;
                    self.game_sent = None;
                    self.revision = next;
                    self.projected = panel;
                }
                Err(async_channel::TrySendError::Closed(_)) => return Err("Nex menu closed"),
                Err(async_channel::TrySendError::Full(_)) => {}
            }
            return Ok(());
        }
        if self.pending.is_none()
            && self.sample_revision == revision
            && media == self.home_media
            && ((!home && self.hit != Hit::Display) || self.last_dock_auto_hide == dock_auto_hide)
        {
            return Ok(());
        }
        // Keep one HWND, focus owner and return target. Commit the new domain
        // and its bindings together only after the view update was accepted.
        let page = self.pending.or(self.page);
        let hit = page.map_or(self.hit, Page::source);
        // Build the next stack transactionally. A full channel leaves the
        // visible back command, hardware receipts and stack unchanged.
        let mut history = self.history.clone();
        if let (Some(from), Some(to)) = (self.page, self.pending) {
            if to == Page::Home {
                history.clear();
            } else if history.last() == Some(&to) {
                history.pop();
            } else {
                history.push(from);
            }
        }
        let mut panel = match page {
            Some(Page::Playing) => center::playing_panel(machine, &media),
            Some(Page::Home) => center::home_panel(machine, dock_auto_hide, &media),
            Some(p) => p.panel(machine, dock_auto_hide),
            None => menu_model::capture_with_settings(hit, game, machine, dock_auto_hide),
        };
        if let Some(&parent) = history.last().filter(|_| !home) {
            panel.rows[0].choice = Some(Choice::Navigate(parent));
            // A nested page already exposes its parent in the pinned header.
            if parent != Page::Home {
                let mut first = true;
                panel.rows.retain(|row| {
                    let keep = first || row.choice != Some(Choice::Navigate(parent));
                    first = false;
                    keep
                });
            }
        }
        let radio_id = menu_model::unique_radio(machine, hit).map(|r| r.device_id.clone());
        let home_radios = [Hit::Network, Hit::Bluetooth].map(|h| {
            home.then(|| menu_model::unique_radio(machine, h).map(|r| r.device_id.clone()))
                .flatten()
        });
        let brightness_token = if hit == Hit::Display || home {
            machine.brightness_generation
        } else {
            0
        };
        let sound = (hit == Hit::Sound || home).then(|| super::sound::Binding::new(machine));
        let bindings_changed = sound != self.sound
            || radio_id != self.radio_id
            || self.brightness_token != brightness_token
            || self.home_radios != home_radios
            || self.home_media.key != media.key;
        if page != self.page || panel != self.projected || bindings_changed {
            let next = self.revision.wrapping_add(1);
            match self.close.try_send(View {
                bindings_changed,
                revision: next,
                page,
                panel: panel.clone(),
            }) {
                Ok(()) => {
                    self.history = history;
                    self.page = page;
                    self.hit = hit;
                    self.pending = None;
                    self.revision = next;
                    self.projected = panel;
                    self.radio_id = radio_id;
                    self.home_radios = home_radios;
                    self.home_media = media;
                    self.sound = sound;
                    self.brightness_token = brightness_token;
                }
                Err(async_channel::TrySendError::Full(_)) => return Ok(()),
                Err(async_channel::TrySendError::Closed(_)) => {
                    return Err("native dropdown channel closed");
                }
            }
        }
        self.last_dock_auto_hide = dock_auto_hide;
        self.sample_revision = revision;
        Ok(())
    }
    pub(super) fn return_target(&self) -> Option<Foreground> {
        self.previous
    }

    pub(super) fn changed(&self, model: &super::Model, game_mode: bool) -> bool {
        self.palette
            != (
                model.surface,
                if self.hit == Hit::Menu {
                    self.palette.1
                } else {
                    game_mode
                },
                model.material,
            )
    }
    pub(super) fn close_from_strip(self) {
        let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
        let restore = win::owned(hwnd, self.lifetime.token)
            && unsafe { GetForegroundWindow() as isize } == hwnd;
        let previous = self.previous;
        drop(self);
        if restore && let Some(previous) = previous.filter(|p| p.valid()) {
            unsafe {
                SetForegroundWindow(previous.hwnd as _);
            }
        }
    }

    pub(super) fn token(&self) -> usize {
        self.lifetime.token
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.lifetime.revoke();
        self.close.close();
    }
}

pub(super) struct Request {
    anchor_x: i32,
    material: Material,
    calendar: bool,
    lifetime: Arc<Lifetime>,
    close: async_channel::Receiver<View>,
    page: Option<Page>,
    band: Band,
    panel: Panel,
    surface: u32,
    ink: u32,
    light: bool,
    events: Events,
    previous: Option<Foreground>,
}
pub(super) fn request(
    token: usize,
    strip_hwnd: isize,
    strip: Band,
    edge: i32,
    model: &super::Model,
    previous: Option<Foreground>,
    game_mode: bool,
    dock_auto_hide: bool,
    hit: Hit,
    machine: &crate::status::Status,
    revision: u64,
    events: Events,
    now: Instant,
) -> Option<(Lease, Request)> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(
            MonitorFromWindow(strip_hwnd as _, MONITOR_DEFAULTTONEAREST),
            &mut info,
        ) == 0
        {
            return None;
        }
    }
    let work = info.rcWork;
    let page = Page::from_hit(hit);
    let home_media = if page == Some(Page::Home) {
        center::media()
    } else {
        center::HomeMedia::default()
    };
    let mut panel = match page {
        Some(Page::Home) => center::home_panel(machine, dock_auto_hide, &home_media),
        Some(p) => p.panel(machine, dock_auto_hide),
        None => menu_model::capture_with_settings(hit, game_mode, machine, dock_auto_hide),
    };
    if hit == Hit::Menu
        && model.update.is_some()
        && let Some(row) = panel
            .rows
            .iter_mut()
            .find(|row| row.choice == Some(Choice::Nex("updates")))
    {
        row.label = "Update available".into();
        row.detail = model.update.clone().unwrap_or_default();
    }
    let height = rhythm::natural_height(&panel.rows);
    // Right-hand items align with the calendar panel; only the Nex menu stays
    // anchored at its own left-side control.
    let right_aligned = hit != Hit::Menu;
    let r = menu_policy::place(
        Rect {
            x: strip.x,
            y: strip.y,
            w: strip.w,
            h: strip.h,
        },
        Rect {
            x: work.left,
            y: work.top,
            w: work.right.checked_sub(work.left)?,
            h: work.bottom.checked_sub(work.top)?,
        },
        if right_aligned && hit != Hit::Tray {
            10_000
        } else {
            edge
        },
        strip.dpi,
        if page.is_some() {
            center::HOME_HEIGHT
        } else if hit == Hit::Tray {
            140
        } else if hit == Hit::Clock {
            412
        } else if hit == Hit::Menu {
            height
        } else {
            height.clamp(160, 354)
        },
        if right_aligned {
            menu_policy::Anchor::End
        } else {
            menu_policy::Anchor::Start
        },
        match hit {
            Hit::Tray => 204,
            Hit::Menu => 300,
            Hit::Clock => 300,
            _ if page.is_some() => center::HOME_WIDTH,
            _ => 306,
        },
    )?;
    let lifetime = Arc::new(Lifetime {
        token,
        live: AtomicBool::new(true),
        hwnd: AtomicIsize::new(0),
    });
    let (tx, rx) = async_channel::bounded(1);
    Some((
        Lease {
            tray: (hit == Hit::Tray).then(super::system_tray::Session::start),
            lifetime: lifetime.clone(),
            close: tx,
            page,
            pending: None,
            history: Vec::new(),
            game_sent: None,
            hit,
            anchor: hit,
            sample_revision: revision,
            calendar: (hit == Hit::Clock).then(Default::default),
            sound: matches!(hit, Hit::Sound | Hit::Controls)
                .then(|| super::sound::Binding::new(machine)),
            last_dock_auto_hide: dock_auto_hide,
            brightness_token: if matches!(hit, Hit::Display | Hit::Controls) {
                machine.brightness_generation
            } else {
                0
            },
            revision: 0,
            radio_id: menu_model::unique_radio(machine, hit).map(|r| r.device_id.clone()),
            home_radios: [Hit::Network, Hit::Bluetooth].map(|h| {
                (hit == Hit::Controls)
                    .then(|| menu_model::unique_radio(machine, h).map(|r| r.device_id.clone()))
                    .flatten()
            }),
            home_media,
            projected: panel.clone(),
            due: Some(now + Duration::from_secs(3)),
            previous,
            palette: (model.surface, game_mode, model.material),
        },
        Request {
            anchor_x: (i64::from(strip.x) + (i64::from(strip.w) * i64::from(edge) + 5000) / 10000
                - i64::from(r.x))
            .clamp(0, i64::from(r.w)) as i32,
            calendar: hit == Hit::Clock,
            lifetime,
            close: rx,
            page,
            band: Band {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                dpi: strip.dpi,
            },
            panel,
            material: model.material,
            surface: model.surface,
            ink: model.ink,
            light: model.light_surface,
            events,
            previous,
        },
    ))
}

use menu_policy::TRAY_COLUMNS;
const TRAY_TILE: f32 = 40.;
const TRAY_CAPTION: f32 = 24.;
const TRAY_GAP: f32 = 2.;
struct Menu {
    hovered_tray: Option<usize>,
    tray_anchors: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<usize, [i32; 2]>>>,
    tray_images: std::collections::HashMap<usize, Arc<gpui::Image>>,
    motion: bool,
    reveal: Option<morph::Reveal>,
    mask: Option<win::Mask>,
    optic: Option<crate::overlay::refraction::popover::Optic>,
    optical_attempted: bool,
    optical_pending: bool,
    reveal_wait: Option<Instant>,
    optical_theme: Option<Theme>,
    theme: Theme,
    ink_transition: InkTransition,
    optical_wake: async_channel::Sender<()>,
    backdrop: Surface,
    material: Material,
    page: Option<Page>,
    calendar: Option<super::calendar::Calendar>,
    confirming: bool,
    calendar_labels: Option<super::calendar::Labels>,
    clock_source: Option<Panel>,
    notices: bool,
    lifetime: Arc<Lifetime>,
    events: Events,
    band: Band,
    previous: Option<Foreground>,
    panel: Panel,
    revision: u64,
    selected: Option<usize>,
    keyboard_focus: bool,
    pressed: Option<(u64, Choice)>,
    waiting: Vec<(Choice, Instant)>,
    unconfirmed_device: Option<Choice>,
    drag: Option<(Rail, u64, u8)>,
    last_set: Option<(Rail, u8, Instant)>,
    level_feedback: Option<Task<()>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    surface: u32,
    ink: u32,
    light: bool,
    drawing: bool,
    presented: bool,
    done: bool,
}

#[path = "menu_calendar.rs"]
mod calendar_ui;
#[path = "menu_center.rs"]
mod center_ui;
#[path = "menu_morph.rs"]
mod morph;
#[path = "menu_rhythm.rs"]
mod rhythm;
#[path = "menu_slider.rs"]
mod slider;
impl Menu {
    fn finish(&mut self, choice: Option<Choice>, restore: bool) {
        if self.done {
            return;
        }
        self.done = true;
        self.reveal = None;
        // Closing is immediate on purpose: Solid, clipped Acrylic and live
        // Glass each own a lower layer, so a fade that leaves that layer up
        // shows a blank panel/lens, and an optical teardown racing the fade
        // commits an Acrylic fallback flash. The open transition stays smooth;
        // the exit just withdraws cleanly.
        if let Some(optic) = self.optic.take() {
            optic.stop();
        }
        // Check before withdrawing the active popup (which can change foreground).
        let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
        let was_ours = win::owned(hwnd, self.lifetime.token)
            && unsafe { GetForegroundWindow() as isize } == hwnd;
        if self.lifetime.live.swap(false, Ordering::AcqRel) {
            win::withdraw(hwnd, self.lifetime.token);
            if restore
                && was_ours
                && let Some(previous) = self.previous.filter(|p| p.valid())
            {
                unsafe {
                    SetForegroundWindow(previous.hwnd as _);
                }
            }
            let _ = self
                .events
                .send(Reply::MenuDone(self.lifetime.token, self.revision, choice));
        }
    }
    fn pending_change(&self, choice: Choice) -> bool {
        self.waiting.iter().any(|(item, _)| *item == choice)
    }

    fn activate(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if !self.presented || self.done {
            return;
        }
        if matches!(
            choice,
            Choice::Radio { .. }
                | Choice::AudioMute { .. }
                | Choice::Device { .. }
                | Choice::DockAutoHide(_)
                | Choice::Nex("game-mode")
        ) {
            if self.pending_change(choice) {
                return;
            }
            if matches!(choice, Choice::Device { .. }) {
                self.unconfirmed_device = None;
            }
            let sent = Instant::now();
            self.waiting.push((choice, sent));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = this.update(cx, |v, cx| {
                    // A confirmed device change replaces the binding and
                    // clears this receipt before the timer runs.
                    if matches!(choice, Choice::Device { .. })
                        && v.waiting.contains(&(choice, sent))
                    {
                        v.unconfirmed_device = Some(choice);
                    }
                    v.waiting.retain(|(_, stamp)| *stamp != sent);
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }
        if let Choice::ClockTab(notices) = choice {
            self.switch_clock(notices, cx);
        } else if let Choice::Navigate(page) = choice {
            let _ = self
                .events
                .send(Reply::Navigate(self.lifetime.token, self.revision, page));
        } else if matches!(choice, Choice::Dismiss(_) | Choice::ClearShown) {
            if choice == Choice::ClearShown && !self.confirming {
                self.confirming = true;
                cx.notify();
                return;
            }
            self.confirming = false;
            self.selected = None;
            let _ = self.events.send(Reply::NotificationAction(
                self.lifetime.token,
                self.revision,
                choice,
            ));
            cx.notify();
        } else if matches!(choice, Choice::Tray(..) | Choice::Overflow(_))
            || choice == Choice::Nex("game-mode")
            || self.page.is_some()
                && matches!(
                    choice,
                    Choice::Radio { .. } | Choice::DockAutoHide(_) | Choice::Media(_)
                )
        {
            let anchor = if let Choice::Tray(slot, true) = choice {
                // The paint pass already applied scrolling, padding and DPI.
                // Never dispatch against a previous generation's rectangle.
                let Some(point) = self.tray_anchors.borrow().get(&slot).copied() else {
                    return;
                };
                Some(point)
            } else {
                None
            };
            let _ = self.events.send(Reply::HomeAction(
                self.lifetime.token,
                self.revision,
                choice,
                anchor,
            ));
        } else if matches!(choice, Choice::AudioMute { .. } | Choice::Device { .. }) {
            let _ = self.events.send(Reply::AudioAction(
                self.lifetime.token,
                self.revision,
                choice,
            ));
        } else if !matches!(choice, Choice::Level(_)) {
            self.finish(Some(choice), true);
        }
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        let modifiers = e.keystroke.modifiers;
        if self.presented
            && !self.done
            && (key == "contextmenu" || (key == "f10" && modifiers.shift))
            && let Some(Choice::Tray(slot, _)) =
                self.selected.and_then(|i| self.panel.rows.get(i)?.choice)
        {
            self.activate(Choice::Tray(slot, true), cx);
            cx.stop_propagation();
            return;
        }
        let tab_forward = tab_direction(key, modifiers);
        if !self.presented || (modifiers.modified() && tab_forward.is_none()) {
            return;
        }
        // Keyboard input settles geometry immediately; do not navigate behind a clip.
        if self.reveal.take().is_some() {
            cx.notify();
        }
        if let Some(row) = self.selected.and_then(|i| self.panel.rows.get(i))
            && let (Some(Choice::Level(rail)), Some(level)) = (row.choice, row.level)
        {
            let start = self
                .last_set
                .filter(|(r, _, t)| *r == rail && t.elapsed() < Duration::from_millis(650))
                .map_or(level, |(_, v, _)| v);
            if let Some(value) = super::level_policy::adjust(start, e.keystroke.key.as_str()) {
                self.keyboard_focus = true;
                self.send_level(rail, value, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if self.calendar.is_some() {
            if matches!(key, "left" | "right")
                && (self.notices || matches!(self.selected, Some(0 | 1)))
            {
                self.keyboard_focus = true;
                self.switch_clock(key == "right", cx);
                cx.stop_propagation();
                return;
            }
            let delta = match key {
                _ if self.notices => None,
                "left" => Some(if self.calendar_labels.as_ref().is_some_and(|l| l.rtl) {
                    1
                } else {
                    -1
                }),
                "right" => Some(if self.calendar_labels.as_ref().is_some_and(|l| l.rtl) {
                    -1
                } else {
                    1
                }),
                "pageup" => Some(-1),
                "pagedown" => Some(1),
                "t" => Some(0),
                _ => None,
            };
            if let Some(delta) = delta {
                self.change_month(delta, cx);
                cx.stop_propagation();
                return;
            }
            if key == "escape" && self.confirming {
                self.confirming = false;
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !matches!(key, "enter" | "space") {
                self.confirming = false;
            }
        }
        match key {
            "right"
                if self
                    .selected
                    .and_then(|i| self.panel.rows.get(i))
                    .is_some_and(
                        |r| matches!(r.choice, Some(Choice::Navigate(p)) if p != Page::Home),
                    ) =>
            {
                if let Some(choice) = self.selected.and_then(|i| self.panel.rows.get(i)?.choice) {
                    self.keyboard_focus = true;
                    self.activate(choice, cx);
                }
            }
            "backspace" | "left" if self.page.is_some_and(|page| page != Page::Home) => {
                self.keyboard_focus = true;
                if let Some(back) = self.panel.rows.first().and_then(|r| r.choice) {
                    self.activate(back, cx);
                }
            }
            "left" | "right" | "up" | "down" if self.tray_count() > 0 => {
                self.keyboard_focus = true;
                let apps = self.tray_count();
                self.selected = self
                    .selected
                    .and_then(|i| match key {
                        "up" | "down" => menu_policy::tray_vertical(i, apps, key == "down"),
                        _ => None,
                    })
                    .map(|i| if i == self.panel.rows.len() { 0 } else { i })
                    .or_else(|| {
                        menu_model::selectable(
                            &self.panel.rows,
                            self.selected,
                            matches!(key, "down" | "right"),
                        )
                    });
            }
            "up" | "down" | "tab" => {
                self.keyboard_focus = true;
                self.selected = menu_model::selectable(
                    &self.panel.rows,
                    self.selected,
                    tab_forward.unwrap_or(key == "down"),
                );
                if tab_forward.is_some() {
                    window.prevent_default();
                }
            }
            "home" | "end" => {
                self.keyboard_focus = true;
                self.selected =
                    menu_model::selectable(&self.panel.rows, None, e.keystroke.key == "home")
            }
            "enter" | "space" if !e.is_held => {
                if let Some(choice) = self
                    .selected
                    .and_then(|i| self.panel.rows.get(i))
                    .and_then(|r| r.choice)
                {
                    if !matches!(choice, Choice::Level(_)) {
                        self.activate(choice, cx)
                    }
                }
            }
            "escape" => self.finish(None, true),
            _ => return,
        }
        if let Some(i) = self
            .selected
            .and_then(|index| self.list_index(index))
            .filter(|_| self.bento().is_none())
        {
            self.scroll.scroll_to_item(i)
        }
        cx.stop_propagation();
        cx.notify();
    }
}
// Bluetooth SIG major and minor class bits. Ignore service flags.
fn bluetooth_icon(class: u32) -> &'static str {
    match (class >> 8 & 31, class >> 2 & 63) {
        (1, _) => "controls-monitor.svg",
        (4, 1 | 2 | 6) => "bar-headset.svg",
        (4, 5) => "controls-output.svg",
        (5, 16..=31) => "bar-keyboard.svg",
        (5, 32..=47) => "bar-pointer.svg",
        _ => "bar-bluetooth.svg",
    }
}

/// Shift reverses Tab; Ctrl/Alt/Windows chords still belong to the OS.
fn tab_direction(key: &str, mut modifiers: Modifiers) -> Option<bool> {
    let forward = !modifiers.shift;
    modifiers.shift = false;
    (key == "tab" && !modifiers.modified()).then_some(forward)
}

impl Menu {
    // Uncloaking and foreground activation can lag the GPUI presentation
    // callback. Do not permanently select fallback on that first draw.
    fn ready_for_optics(&mut self, hwnd: isize, window: &Window) -> bool {
        if !crate::overlay::refraction::popover::enabled()
            || (unsafe { GetForegroundWindow() as isize } == hwnd
                && win::placed(hwnd, self.band)
                && win::revealed(hwnd))
        {
            return true;
        }
        if self.reveal_wait.get_or_insert_with(Instant::now).elapsed() >= Duration::from_millis(120)
        {
            return true;
        }
        window.request_animation_frame();
        false
    }

    fn list_index(&self, index: usize) -> Option<usize> {
        let apps = self.tray_count();
        if apps > 0 {
            return Some(menu_policy::tray_line(index, apps));
        }
        let head = if self.calendar.is_some() {
            2
        } else {
            self.page.map_or(0, Page::header_len)
        };
        if index < head {
            return None;
        }
        if self.page == Some(Page::Playing) {
            return Some(usize::from(index >= 5));
        }
        let mut n = usize::from(self.calendar.is_some() && !self.notices);
        for i in head..=index {
            if self.paired_mute(i) {
                continue;
            }
            n += 1;
        }
        n.checked_sub(1)
    }
    fn paired_mute(&self, i: usize) -> bool {
        if i == 0 || self.page == Some(Page::Home) {
            return false;
        }
        matches!((self.panel.rows[i-1].choice,self.panel.rows[i].choice),
            (Some(Choice::Level(a)),Some(Choice::AudioMute{rail:b,..})) if a==b)
    }
    fn body_ink(&self) -> Rgba {
        self.theme.text
    }
    fn secondary(&self) -> Rgba {
        self.theme.text_dim
    }

    fn accent(&self) -> Rgba {
        blue(self.theme)
    }

    fn hover_fill(&self) -> Rgba {
        feedback(self.theme, Face::Plain).0
    }

    fn focus_ink(&self) -> Rgba {
        self.theme.focus
    }

    fn divider(&self) -> Div {
        div()
            .flex_none()
            .h(px(rhythm::SEPARATOR))
            .pt(px(rhythm::SMALL_GAP))
            .px(px(rhythm::INSET))
            .child(div().h(px(rhythm::STROKE)).bg(self.theme.divider))
    }

    fn section(&self, separate: bool) -> Div {
        // Keep exactly one direct list child per model row for scroll_to_item.
        div()
            .flex_none()
            .when(separate, |s| s.child(self.divider()))
    }

    /// The same press identity, focus ring and hit rectangle for command rows,
    /// header shortcuts and notification actions. An inert label is never a button.
    fn target(&self, i: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let button = div()
            .id(("popup-item", i))
            .rounded(px(rhythm::RADIUS))
            .flex()
            .gap(px(rhythm::GAP))
            .items_center()
            .px(px(rhythm::TARGET_PAD))
            .border(px(rhythm::STROKE))
            .border_color(transparent_black());
        let Some(choice) = self.panel.rows[i].choice else {
            return button;
        };
        if self.pending_change(choice) {
            return button.opacity(0.62);
        }
        let revision = self.revision;
        let face = match choice {
            Choice::AudioMute { was: true, .. } => Face::Accent,
            Choice::AudioMute { .. }
            | Choice::Media(
                center::MediaButton::Previous
                | center::MediaButton::PlayPause
                | center::MediaButton::Next,
            )
            | Choice::ClockTab(_)
            | Choice::Dismiss(_)
            | Choice::ClearShown => Face::Raised,
            Choice::Navigate(_) if i == 0 && self.page != Some(Page::Home) => Face::Raised,
            _ => Face::Plain,
        };
        let (mut hover, mut pressed) = feedback(self.theme, face);
        if matches!(
            choice,
            Choice::Radio { .. } | Choice::Nex("game-mode") | Choice::DockAutoHide(_)
        ) {
            // Keep the switch itself primary while the full row stays clickable.
            hover.a = 0.055;
            pressed.a = 0.10;
        }
        let focus = self.focus_ink();
        button
            .cursor_pointer()
            .when(self.keyboard_focus && self.selected == Some(i), |s| {
                s.border_color(focus)
            })
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, _, _| {
                    v.keyboard_focus = false;
                    v.pressed =
                        (v.presented && v.revision == revision).then_some((revision, choice));
                }),
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.presented
                    && v.revision == revision
                    && v.pressed.take() == Some((revision, choice))
                {
                    v.selected = Some(i);
                    v.activate(choice, cx);
                    cx.notify();
                }
            }))
    }

    /// Shared visual vocabulary for native dropdowns. Static rows remain
    /// labels; only actual actions receive an icon/hover affordance.
    fn is_device_row(&self, row: &menu_model::Row) -> bool {
        matches!(self.page, Some(Page::Outputs | Page::Mixer))
            && (matches!(row.choice, Some(Choice::Device { .. }))
                || (row.choice.is_none() && row.checked))
    }

    fn tray_tile(
        &self,
        i: usize,
        slot: usize,
        row: &menu_model::Row,
        cx: &mut Context<Self>,
    ) -> Div {
        let icon = div()
            .size(px(26.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center();
        let icon = if let Some(image) = self.tray_images.get(&slot) {
            icon.child(img(image.clone()).size(px(19.)))
        } else {
            icon.rounded(px(8.))
                .bg(self.hover_fill())
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    row.label
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                )
        };
        let revision = self.revision;
        let context = Choice::Tray(slot, true);
        let anchors = self.tray_anchors.clone();
        let band = self.band;
        let tile = self
            .target(i, cx)
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_center()
            .relative()
            .child(
                canvas(
                    move |bounds, window, _| {
                        let scale = window.scale_factor();
                        let x = (f32::from(bounds.right()) * scale).round() as i32;
                        let y = ((f32::from(bounds.bottom()) + 4.) * scale).round() as i32;
                        anchors
                            .borrow_mut()
                            .insert(slot, [band.x + x, band.y + y.clamp(0, band.h - 1)]);
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(icon)
            .on_hover(cx.listener(move |v, over: &bool, _, cx| {
                if *over {
                    v.hovered_tray = Some(slot);
                    v.keyboard_focus = false;
                } else if v.hovered_tray == Some(slot) {
                    v.hovered_tray = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, _, _| {
                    v.keyboard_focus = false;
                    v.pressed = Some((revision, context));
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |v, _, _, cx| {
                    if v.revision == revision && v.pressed.take() == Some((revision, context)) {
                        v.selected = Some(i);
                        v.activate(context, cx);
                    }
                }),
            );
        div().flex_1().min_w_0().flex().h_full().child(tile)
    }
    fn tray_count(&self) -> usize {
        self.panel
            .rows
            .iter()
            .take_while(|row| matches!(row.choice, Some(Choice::Tray(..))))
            .count()
    }

    fn row_icon(&self, row: &menu_model::Row) -> Option<&'static str> {
        if row.heading {
            return None;
        }
        use crate::audio_mixer::checked::Flow;
        match row.choice {
            Some(Choice::Navigate(Page::Outputs)) => Some("bar-sound.svg"),
            Some(Choice::Navigate(Page::Playing)) => Some("controls-music.svg"),
            Some(Choice::Navigate(Page::Tools)) => Some("controls-tools.svg"),
            Some(Choice::Navigate(Page::Mixer)) => Some("controls-mixer.svg"),
            Some(Choice::Navigate(Page::Display)) => Some("controls-sun.svg"),
            Some(Choice::Navigate(Page::Network)) => Some("bar-wifi.svg"),
            Some(Choice::Navigate(Page::Bluetooth)) => Some("bar-bluetooth.svg"),
            Some(Choice::Radio {
                panel: Hit::Network,
                ..
            }) => Some("bar-wifi.svg"),
            Some(Choice::Radio {
                panel: Hit::Bluetooth,
                ..
            }) => Some("bar-bluetooth.svg"),
            Some(Choice::AudioMute {
                rail: Rail::Input,
                was,
            }) => Some(if was {
                "controls-mic-off.svg"
            } else {
                "controls-mic.svg"
            }),
            Some(Choice::AudioMute { was, .. }) => Some(if was {
                "bar-muted.svg"
            } else {
                "bar-sound.svg"
            }),
            Some(Choice::Device {
                flow: Flow::Input, ..
            }) => Some("controls-mic.svg"),
            Some(Choice::Device {
                flow: Flow::Output, ..
            }) => Some("controls-output.svg"),
            Some(Choice::DockAutoHide(_)) => Some("controls-dock.svg"),
            Some(Choice::Nex(id)) => match id {
                "open" => Some("search.svg"),
                "all-apps" => Some("show-apps.svg"),
                "settings" => Some("settings.svg"),
                "updates" => Some("command-update.svg"),
                "game-mode" => Some("controls-monitor.svg"),
                "lock" => Some("power-lock.svg"),
                "sleep" => Some("power-sleep.svg"),
                "shutdown" => Some("power-shutdown.svg"),
                "restart" => Some("power-restart.svg"),
                "sign-out" => Some("power-signout.svg"),
                "quit" => Some("bar-quit.svg"),
                _ => None,
            },
            Some(Choice::Quick(action)) => {
                use center::QuickAction::*;
                Some(match action {
                    Calculator => "controls-calculator.svg",
                    Clock => "controls-clock.svg",
                    Snip => "controls-snip.svg",
                    Focus => "controls-moon.svg",
                    Cast => "controls-cast.svg",
                    NightLight => "controls-night.svg",
                    TaskView => "controls-task-view.svg",
                    VolumeMixer => "controls-mixer.svg",
                    AvailableNetworks => "bar-wifi.svg",
                    MicrophonePrivacy => "controls-mic.svg",
                    AdvancedDisplay => "controls-sun.svg",
                    Settings => "settings.svg",
                    Power => "power-button.svg",
                })
            }
            Some(Choice::RestoreTaskbar) => Some("controls-monitor.svg"),
            Some(Choice::Overflow(_)) => Some("controls-up.svg"),
            Some(Choice::DateTimeSettings) => Some("controls-clock.svg"),
            Some(Choice::Windows(Hit::Clock)) => Some("controls-bell.svg"),
            Some(Choice::Windows(Hit::Display)) => Some("controls-monitor.svg"),
            Some(Choice::WifiSettings) => Some("command-settings.svg"),
            Some(Choice::Windows(_) | Choice::NotificationAccess) => Some("settings.svg"),
            _ if row.label == "Battery" => Some("controls-battery.svg"),
            _ if self.page == Some(Page::Bluetooth) => {
                Some(bluetooth_icon(row.bluetooth_class.unwrap_or_default()))
            }
            _ if row.checked && row.choice.is_none() && self.page == Some(Page::Outputs) => {
                Some("controls-output.svg")
            }
            _ if row.checked && row.choice.is_none() && self.page == Some(Page::Mixer) => {
                Some("controls-mic.svg")
            }
            _ if row.meta.as_deref() == Some("Wired") => Some("bar-wired.svg"),
            _ if row.meta.as_deref() == Some("Wi-Fi") => Some("bar-wifi.svg"),
            _ => None,
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        if self.panel.title == "System tray" {
            let app = if self.keyboard_focus {
                self.selected
                    .and_then(|i| self.panel.rows.get(i))
                    .filter(|row| matches!(row.choice, Some(Choice::Tray(..))))
            } else {
                self.hovered_tray.and_then(|slot| {
                    self.panel
                        .rows
                        .iter()
                        .find(|row| row.choice == Some(Choice::Tray(slot, false)))
                })
            };
            let caption = if !self.panel.badge.is_empty() {
                self.panel.badge.to_string()
            } else if let Some(row) = app {
                row.label.clone()
            } else {
                self.panel.title.to_string()
            };
            return div()
                .px(px(4.))
                .flex_none()
                .h(px(TRAY_CAPTION))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(caption);
        }
        let header = div()
            .h(px(rhythm::BUTTON))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(rhythm::SMALL_GAP))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(16.));
        if self.calendar.is_some() {
            return self.clock_header(cx);
        }
        if let Some(page) = self.page {
            return self.center_header(header, page, cx);
        }
        header
            .px(px(rhythm::INSET))
            .child(div().flex_1().min_w_0().truncate().child(self.panel.title))
            .when(!self.panel.badge.is_empty(), |s| {
                s.child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.secondary())
                        .max_w(px(100.))
                        .truncate()
                        .child(self.panel.badge),
                )
            })
    }
}

// Feedback overlays follow the local material ink. Never replace a
// saturated toggle with translucent ink under its white foreground glyph.
#[derive(Clone, Copy)]
enum Face {
    Plain,
    Raised,
    Accent,
}
fn feedback(theme: Theme, face: Face) -> (Rgba, Rgba) {
    let shade = |alpha| Rgba {
        a: alpha,
        ..theme.text
    };
    match face {
        Face::Plain => (shade(0.09), shade(0.16)),
        Face::Raised => (shade(0.19), shade(0.25)),
        Face::Accent => {
            let base = blue(theme);
            let lift = |k: f32| Rgba {
                r: base.r + (1. - base.r) * k,
                g: base.g + (1. - base.g) * k,
                b: base.b + (1. - base.b) * k,
                ..base
            };
            let press = Rgba {
                r: base.r * 0.84,
                g: base.g * 0.84,
                b: base.b * 0.84,
                ..base
            };
            (lift(0.10), press)
        }
    }
}

#[cfg(test)]
mod gpui_popup_feedback_tests {
    use super::{Face, Theme, ThemeMode, blue, feedback};
    #[test]
    fn gpui_popup_hover_keeps_checked_faces_opaque_and_raised_controls_visible() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = Theme::for_mode(mode);
            let (hover, press) = feedback(theme, Face::Accent);
            assert_eq!((hover.a, press.a), (1., 1.));
            assert!(hover.b > blue(theme).b && blue(theme).b > press.b);
            let (plain, down) = feedback(theme, Face::Plain);
            let (raised, pushed) = feedback(theme, Face::Raised);
            assert!(plain.a < down.a && raised.a > 0.16 && raised.a < pushed.a);
        }
    }
}

fn blue(theme: Theme) -> Rgba {
    if theme.text.r > 0.5 {
        rgb(0x478ff5)
    } else {
        rgb(0x126fe0)
    }
}

impl Client for Menu {
    const ROLE: &'static str = "AppBar dropdown";

    fn surface(&mut self) -> &mut Surface {
        &mut self.backdrop
    }
    fn style(&self) -> (PanelBackground, ThemeMode) {
        let glass = matches!(self.material, Material::Glass { .. });
        let planned = glass && {
            let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
            hwnd != 0
                && crate::overlay::refraction::popover::enabled()
                && super::acrylic_allowed(hwnd)
                && crate::overlay::refraction::popover::selected(
                    self.previous.filter(|p| p.valid()).map(|p| p.hwnd),
                )
                .is_some()
        };
        let fallback = glass
            && (!planned
                || (self.optical_attempted && self.optic.as_ref().is_none_or(|o| o.fallback())));
        self.material.popup_style(self.light, fallback)
    }
    fn material_policy(&self) -> usize {
        super::acrylic::revision()
    }
    fn layout(&self, window: &Window, raw: isize) -> Layout {
        if self.done
            || !self.lifetime.live.load(Ordering::Acquire)
            || raw != self.lifetime.hwnd.load(Ordering::Acquire)
            || !win::owned(raw, self.lifetime.token)
        {
            return Layout::Waiting;
        }
        if let Some(tiles) = self.bento() {
            let Some((w, h, dpi)) = Layout::measured(window, raw) else {
                return Layout::Waiting;
            };
            Layout::many(
                w,
                h,
                dpi,
                tiles.map(|t| {
                    Some(crate::overlay::gpui_acrylic::Sheet {
                        x: t.x as i32,
                        y: t.y as i32,
                        w: t.w as i32,
                        h: t.h as i32,
                        radius_dip: t.radius,
                    })
                }),
            )
        } else {
            Layout::single(window, raw, 23)
        }
    }
}

impl Render for Menu {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
        let glass = matches!(self.material, Material::Glass { .. });
        let scope = if glass
            && crate::overlay::refraction::popover::enabled()
            && hwnd != 0
            && super::acrylic_allowed(hwnd)
        {
            crate::overlay::refraction::popover::selected(
                self.previous.filter(|p| p.valid()).map(|p| p.hwnd),
            )
        } else {
            None
        };
        let optical_planned = scope.is_some();
        if self.presented
            && !self.done
            && !self.optical_attempted
            && let Material::Glass { settings } = self.material
            && self.ready_for_optics(hwnd, w)
        {
            self.optical_attempted = true;
            if crate::overlay::refraction::popover::enabled() {
                if !super::acrylic_allowed(hwnd) {
                    crate::logging::info(
                        "[gpui] AppBar dropdown optical fallback: Windows material policy denied",
                    );
                } else if let Some(scope) = scope {
                    use crate::overlay::refraction::popover::Scope;
                    let previous = self.previous;
                    if scope == Scope::Display {
                        crate::overlay::refraction::set_capture_exclusion(hwnd, true);
                    }
                    let life = self.lifetime.clone();
                    let band = self.band;
                    let tiles = self.optical_sheets();
                    self.optic = crate::overlay::refraction::popover::Optic::start(
                        hwnd,
                        scope,
                        (band.x, band.y, band.w, band.h),
                        band.dpi,
                        tiles,
                        move || {
                            life.live.load(Ordering::Acquire)
                                && win::owned(hwnd, life.token)
                                && (scope == Scope::Display || previous.is_some_and(|p| p.valid()))
                                && super::acrylic::revision() == settings
                                && unsafe { GetForegroundWindow() as isize } == hwnd
                                && win::placed(hwnd, band)
                                && win::revealed(hwnd)
                        },
                        self.optical_wake.clone(),
                    );
                    if self.optic.is_none() {
                        crate::logging::info(
                            "[gpui] AppBar dropdown optical fallback: could not start popup optics",
                        );
                    }
                } else {
                    crate::logging::info(
                        "[gpui] AppBar dropdown optical fallback: no valid prior foreground window",
                    );
                }
            }
        }
        self.draw_acrylic(w, cx);
        // With no clipped Acrylic layer to release, launch the lower lens in
        // this draw instead of waiting a frame (the Launcher and Dock path).
        if !self.backdrop.has_layer()
            && !self.backdrop.live()
            && let Some(plan) = self.optic.as_ref().and_then(|o| o.startable())
            && let Some(o) = self.optic.as_ref()
            && o.launch(plan)
        {
            cx.notify();
        }
        let ink = self.optic.as_ref().and_then(|o| o.ink());
        let pending = glass
            && ink.is_none()
            && optical_planned
            && self.optic.as_ref().is_none_or(|o| o.pending());
        let base = if self.light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        let mut theme = if let Some(tone) = ink {
            Theme::for_mode(tone.mode()).optical_glass()
        } else if pending {
            Theme::for_mode(base).pending_glass()
        } else if self.backdrop.live() {
            let mut t = Theme::for_mode(base).desktop_acrylic();
            t.border = Theme::acrylic_edge();
            t
        } else {
            Theme::for_mode(base)
        };
        if self.motion
            && self
                .ink_transition
                .sample(&mut theme, ink.is_some(), std::time::Instant::now())
        {
            w.request_animation_frame();
        }
        self.theme = theme;
        self.optical_pending = pending;
        self.optical_theme = ink.map(|_| theme);
        let now = Instant::now();
        let (opacity, animating) = self.present_mask(hwnd, self.presented && !pending, now);
        if animating {
            w.request_animation_frame();
        }
        if !self.drawing
            && !self.done
            && win::owned(hwnd, self.lifetime.token)
            && super::render::viewport_matches(w, self.band)
            && win::placed(hwnd, self.band)
        {
            self.drawing = true;
            let weak = cx.weak_entity();
            w.on_next_frame(move |w, cx| {
                let _ = weak.update(cx, |v, cx| {
                    if v.done || !v.lifetime.live.load(Ordering::Acquire) {
                        return;
                    }
                    // Never open/steal focus *after* the user has switched apps.
                    if Foreground::current() != v.previous {
                        v.finish(None, false);
                        cx.notify();
                        return;
                    }
                    if !win::owned(hwnd, v.lifetime.token)
                        || !super::render::viewport_matches(w, v.band)
                        || !win::placed(hwnd, v.band)
                        || !win::cloak(hwnd, false)
                    {
                        let _ = v.events.send(Reply::MenuFailed(v.lifetime.token));
                        cx.notify();
                        return;
                    }
                    w.focus(&v.focus);
                    // Unlike clicking the strip, explicitly opening a menu transfers
                    // keyboard input to that menu until Escape/selection/outside click.
                    if unsafe { SetForegroundWindow(hwnd as _) } == 0
                        && unsafe { GetForegroundWindow() as isize } != hwnd
                    {
                        // Refused keyboard focus is not a working menu. A
                        // later open must go through a healthy presenter.
                        if Foreground::current() == v.previous {
                            let _ = v.events.send(Reply::MenuFailed(v.lifetime.token));
                        } else {
                            v.finish(None, false);
                        }
                        return;
                    }
                    v.presented = true;
                    crate::logging::info(match v.panel.title {
                        "System tray" => "[nex][bar] native tray presented",
                        "Controls" => "[nex][bar] native Control Center presented",
                        "Network" => "[nex][bar] native Network dropdown presented",
                        "Bluetooth" => "[nex][bar] native Bluetooth dropdown presented",
                        "Display" => "[nex][bar] native Display dropdown presented",
                        "Calendar" => "[nex][bar] native Calendar dropdown presented",
                        "Sound" => "[nex][bar] native Sound dropdown presented",
                        _ => "[nex][bar] native Nex dropdown presented",
                    });
                    let _ = v.events.send(Reply::MenuReady(v.lifetime.token));
                    cx.notify();
                });
            });
            w.request_animation_frame();
            win::finish_paint(hwnd);
        }
        let ink = self.body_ink();
        let mut list = div()
            .id("nex-menu-rows")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let apps = self.tray_count();
        for (line, group) in self.panel.rows[..apps].chunks(TRAY_COLUMNS).enumerate() {
            let mut grid = div()
                .w_full()
                .flex()
                .items_center()
                .h(px(TRAY_TILE))
                .gap(px(TRAY_GAP));
            for (column, row) in group.iter().enumerate() {
                if let Some(Choice::Tray(slot, _)) = row.choice {
                    grid = grid.child(self.tray_tile(line * TRAY_COLUMNS + column, slot, row, cx));
                }
            }
            for _ in group.len()..TRAY_COLUMNS {
                grid = grid.child(div().flex_1().min_w_0());
            }
            list = list.child(grid);
        }
        if !self.notices
            && let Some(cal) = &mut self.calendar
        {
            let now = super::calendar::today();
            if cal.today != now {
                cal.refresh(now);
                self.calendar_labels = None;
            }
            let cal = *cal;
            self.calendar_labels
                .get_or_insert_with(|| super::calendar::labels(cal));
            if let Some(labels) = &self.calendar_labels {
                list = list.child(self.month_grid(cal, labels, cx));
            }
        }
        if self.page == Some(Page::Playing) {
            list = list.child(self.media_content(true, cx));
        }
        for (i, r) in self
            .panel
            .rows
            .iter()
            .enumerate()
            .skip(if self.calendar.is_some() {
                2
            } else if self.page == Some(Page::Playing) {
                5
            } else {
                self.page.map_or(0, Page::header_len)
            })
            .filter(|(i, _)| !self.paired_mute(*i))
            .filter(|_| self.bento().is_none())
        {
            if let Some(choice @ (Choice::Dismiss(_) | Choice::ClearShown)) = r.choice {
                list = list.child(self.notification_row(i, r, choice, cx));
                continue;
            }
            if i < apps {
                continue;
            }
            let section = self.section(r.separator);
            if r.level.is_none()
                && r.choice.is_none()
                && matches!(
                    r.label.as_str(),
                    "Brightness" | "Output volume" | "Input volume"
                )
            {
                let rail = match r.label.as_str() {
                    "Brightness" => Rail::Brightness,
                    "Input volume" => Rail::Input,
                    _ => Rail::Output,
                };
                list = list.child(
                    section.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .h(px(rhythm::SLIDER))
                            .px(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_size(px(12.))
                                    .child(r.label.clone())
                                    .child(div().text_color(self.secondary()).child("Unavailable")),
                            )
                            .child(self.disabled_track(rail, self.theme)),
                    ),
                );
                continue;
            }
            if let (Some(Choice::Level(rail)), Some(level)) = (r.choice, r.level) {
                let tile = div()
                    .w_full()
                    .h(px(rhythm::SLIDER))
                    .flex()
                    .items_center()
                    .child(self.level_row(i, rail, &r.label, level, cx));
                list = list.child(section.child(tile));
                continue;
            }
            // Detail lists keep their established compact rhythm. Only
            // meaningful sections get a divider, not a bordered card per row.
            let device = self.is_device_row(r);
            let current = device && r.checked;
            let clipped = device && {
                let width = w.viewport_size().width
                    - px(2. * (rhythm::FRAME + rhythm::INSET) + rhythm::ICON_SLOT + rhythm::GAP);
                let mut font = w.text_style().font();
                font.family = LauncherType::family().into();
                let mut wrapper = cx.text_system().line_wrapper(font, px(13.));
                let fragments = [LineFragment::text(r.label.as_str())];
                wrapper
                    .wrap_line(&fragments, width.max(px(1.)))
                    .next()
                    .is_some()
            };
            let device_hint = r.choice.filter(|_| device).and_then(|choice| {
                if self.pending_change(choice) {
                    Some("Switching…")
                } else if self.unconfirmed_device == Some(choice) {
                    Some("Not confirmed")
                } else {
                    None
                }
            });
            let status = r.choice.is_none()
                && !r.heading
                && matches!(self.page, Some(Page::Network | Page::Bluetooth));
            let connected =
                status && matches!(r.detail.as_str(), "Connected" | "In use" | "Link up");
            let secondary = if r.bluetooth_class.is_some() {
                // The section already names the state. Keep the live dot.
                None
            } else if status && !r.detail.is_empty() {
                Some(match &r.meta {
                    Some(kind) => format!("{kind} · {}", r.detail),
                    None => r.detail.clone(),
                })
            } else if matches!(
                r.choice,
                Some(Choice::Radio {
                    panel: Hit::Network,
                    ..
                })
            ) && r.meta.is_none()
            {
                Some(r.detail.clone())
            } else {
                r.meta.clone()
            };
            let toggle = match r.choice {
                Some(Choice::Radio { on, .. } | Choice::DockAutoHide(on)) => Some(!on),
                Some(Choice::Nex("game-mode")) => Some(r.checked),
                _ => None,
            };
            let row = self
                .target(i, cx)
                .h(px(rhythm::list_height(r, device, secondary.is_some())))
                .when(r.heading, |s| {
                    s.px(px(rhythm::TARGET_PAD))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(11.))
                        .text_color(self.secondary())
                })
                .when(!r.heading, |s| s.text_size(px(13.)).line_height(px(18.)))
                .when_some(self.row_icon(r), |s, icon| {
                    s.child(
                        div()
                            .size(px(rhythm::ICON_SLOT))
                            .flex_none()
                            .when(current, |d| d.rounded_full().bg(self.accent()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(crate::overlay::gpui_chrome::glyph(
                                icon,
                                16.,
                                if current {
                                    rgb(0xffffff)
                                } else {
                                    self.body_ink()
                                },
                            )),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(div().truncate().child(if r.heading {
                            r.label.to_uppercase()
                        } else {
                            r.label.clone()
                        }))
                        .when_some(secondary.as_ref(), |s, meta| {
                            s.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .line_height(px(14.))
                                    .text_color(self.secondary())
                                    .child(meta.clone()),
                            )
                        }),
                )
                .when(connected, |s| {
                    s.child(div().size(px(7.)).rounded_full().bg(rgb(0x5acda0)))
                })
                .when(
                    !device
                        && !status
                        && !r.detail.is_empty()
                        && !matches!(
                            r.choice,
                            Some(Choice::Radio { .. } | Choice::DockAutoHide(_) | Choice::Quick(_))
                        ),
                    |s| {
                        s.child(
                            div()
                                .max_w(px(118.))
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(self.secondary())
                                .child(r.detail.clone()),
                        )
                    },
                )
                .when_some(toggle, |row, active| {
                    let face = if active { Face::Accent } else { Face::Raised };
                    let (hover, _) = feedback(self.theme, face);
                    let live = r.choice.is_some_and(|c| !self.pending_change(c));
                    row.group("bar-switch").child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .w(px(36.))
                            .h(px(21.))
                            .px(px(2.))
                            .rounded_full()
                            .bg(if active {
                                self.accent()
                            } else {
                                self.theme.track
                            })
                            .when(live, |d| d.group_hover("bar-switch", move |s| s.bg(hover)))
                            .when(active, |d| d.justify_end())
                            .child(div().size(px(17.)).rounded_full().bg(rgb(0xffffff))),
                    )
                })
                .when_some(r.choice, |row, choice| match choice {
                    Choice::Navigate(_) => row.child(
                        crate::overlay::gpui_chrome::glyph(
                            "controls-next.svg",
                            13.,
                            self.secondary(),
                        )
                        .flex_none(),
                    ),
                    Choice::Quick(action)
                        if self.page == Some(Page::Tools)
                            && action != center::QuickAction::Focus =>
                    {
                        row
                    }
                    Choice::Windows(_)
                    | Choice::Quick(_)
                    | Choice::NotificationAccess
                    | Choice::DateTimeSettings
                    | Choice::WifiSettings => row.child(crate::overlay::gpui_chrome::glyph(
                        "controls-external.svg",
                        13.,
                        self.secondary(),
                    )),
                    _ => row,
                })
                .when_some(device_hint, |s, hint| {
                    s.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(self.secondary())
                            .child(hint),
                    )
                })
                .when(clipped && device_hint.is_none(), |d| {
                    d.tooltip(crate::overlay::gpui_widgets::tooltip(
                        self.theme,
                        r.label.clone(),
                    ))
                })
                .w_full();
            list = list.child(section.child(row));
        }
        let home_bento = self.bento().is_some();
        let body = if home_bento {
            div()
                .size_full()
                .relative()
                // Keep ink registered to each tile throughout the reveal.
                .opacity(opacity)
                .child(self.home_bento(cx))
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .p(px(rhythm::FRAME))
                .relative()
                .opacity(opacity)
                .child(self.header(cx))
                .child(div().flex_none().h(px(8.)))
                .child(list)
        };
        div()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .when(!home_bento, |s| s.rounded(px(23.)))
            .when(!home_bento && !self.backdrop.live(), |s| {
                s.bg(self.theme.panel_surface)
            })
            .text_color(ink)
            .font_family(LauncherType::family())
            .text_size(px(14.))
            .line_height(px(20.))
            .when(self.backdrop.live() && !home_bento, |s| {
                s.relative()
                    .child(crate::overlay::gpui_acrylic::outline(23.))
            })
            // Pending live Glass paints nothing: the popup stays transparent
            // until the first verified lens frame and its ink arrive together.
            .when(self.optical_pending, |s| s.opacity(0.))
            .child(body)
            .when_some(self.route_caption(), |s, d| s.child(d))
    }
}

pub(super) fn open(req: Request, cx: &mut App) {
    if !req.lifetime.live.load(Ordering::Acquire) {
        return;
    }
    let scale = req.band.dpi as f32 / 96.;
    let r = req.band;
    let bounds = Bounds::new(
        point(px(r.x as f32 / scale), px(r.y as f32 / scale)),
        size(px(r.w as f32 / scale), px(r.h as f32 / scale)),
    );
    let show_clock = req.calendar;
    let (optical_wake, optical_recv) = async_channel::bounded(1);
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            focus: false,
            show: false,
            is_resizable: false,
            titlebar: None,
            ..Default::default()
        },
        |w, cx| {
            cx.new(|cx| {
                cx.on_release(|menu: &mut Menu, cx| {
                    for (_, image) in menu.tray_images.drain() {
                        crate::overlay::gpui_artwork::remove_icon_assets(image, cx);
                    }
                })
                .detach();
                cx.observe_window_activation(w, |v: &mut Menu, w, cx| {
                    if v.presented && !w.is_window_active() {
                        v.finish(None, false);
                        cx.notify();
                    }
                })
                .detach();
                let motion = crate::overlay::platform::animations_enabled();
                Menu {
                    hovered_tray: None,
                    tray_anchors: Default::default(),
                    tray_images: Default::default(),
                    motion,
                    reveal: motion.then(|| morph::Reveal::strip(r, req.anchor_x)),
                    mask: None,
                    optic: None,
                    optical_attempted: false,
                    optical_pending: false,
                    reveal_wait: None,
                    optical_theme: None,
                    theme: Theme::for_mode(if req.light {
                        ThemeMode::Light
                    } else {
                        ThemeMode::Dark
                    }),
                    ink_transition: Default::default(),
                    optical_wake,
                    page: req.page,
                    calendar: req
                        .calendar
                        .then(|| super::calendar::Calendar::new(super::calendar::today())),
                    confirming: false,
                    calendar_labels: None,
                    clock_source: req.calendar.then(|| req.panel.clone()),
                    notices: false,
                    lifetime: req.lifetime.clone(),
                    events: req.events.clone(),
                    band: r,
                    previous: req.previous,
                    panel: if req.calendar {
                        Menu::clock_page(&req.panel, false)
                    } else {
                        req.panel
                    },
                    revision: 0,
                    selected: None,
                    keyboard_focus: false,
                    pressed: None,
                    waiting: Vec::new(),
                    unconfirmed_device: None,
                    drag: None,
                    last_set: None,
                    level_feedback: None,
                    focus: cx.focus_handle(),
                    scroll: ScrollHandle::new(),
                    backdrop: Surface::default(),
                    material: req.material,
                    surface: req.surface,
                    ink: req.ink,
                    light: req.light,
                    drawing: false,
                    presented: false,
                    done: false,
                }
            })
        },
    );
    let Ok(handle) = opened else {
        let _ = req.events.send(Reply::MenuFailed(req.lifetime.token));
        return;
    };
    let prepared = handle
        .update(cx, |v, w, cx| {
            let hwnd = match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd.get(),
                _ => return None,
            };
            win::prepare_popup(hwnd, v.lifetime.token, r).ok()?;

            v.lifetime.hwnd.store(hwnd, Ordering::Release);
            if !v.lifetime.live.load(Ordering::Acquire) {
                win::withdraw(hwnd, v.lifetime.token);
                return None;
            }
            v.present_mask(hwnd, false, Instant::now());
            // The GPUI root, clipped Acrylic layer and optical lens each draw
            // the same 16-DIP rounded contour. Turn off DWM's own rounding and
            // border so the system does not add a second, smaller stale corner
            // or outline around the popup.
            use windows_sys::Win32::Graphics::Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_DONOTROUND, DwmSetWindowAttribute,
            };
            unsafe {
                let round = DWMWCP_DONOTROUND;
                DwmSetWindowAttribute(
                    hwnd as _,
                    DWMWA_WINDOW_CORNER_PREFERENCE as _,
                    &round as *const _ as _,
                    4,
                );
                let none: u32 = DWMWA_COLOR_NONE;
                DwmSetWindowAttribute(
                    hwnd as _,
                    DWMWA_BORDER_COLOR as _,
                    &none as *const _ as _,
                    4,
                );
            }
            cx.notify();
            Some(hwnd)
        })
        .ok()
        .flatten();
    let Some(hwnd) = prepared else {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
        let _ = req.events.send(Reply::MenuFailed(req.lifetime.token));
        return;
    };
    cx.spawn(async move |cx| {
        while optical_recv.recv().await.is_ok() {
            if handle.update(cx, |_, _, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
    .detach();
    if show_clock {
        cx.spawn(async move |cx| {
            loop {
                let (_, due) = super::clock::read(Instant::now());
                cx.background_executor()
                    .timer(
                        due.saturating_duration_since(Instant::now()) + Duration::from_millis(50),
                    )
                    .await;
                if handle.update(cx, |_, _, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    win::sync_client_size(hwnd, r);
    win::finish_paint(hwnd);
    cx.spawn(async move |cx| {
        while let Ok(View {
            bindings_changed,
            revision,
            page,
            panel,
        }) = req.close.recv().await
        {
            if handle
                .update(cx, |v, _, cx| {
                    let panel = if v.calendar.is_some() {
                        let visible = Menu::clock_page(&panel, v.notices);
                        v.clock_source = Some(panel);
                        visible
                    } else {
                        panel
                    };
                    let selected = v
                        .selected
                        .and_then(|i| v.panel.rows.get(i))
                        .and_then(|r| r.choice);
                    v.pressed = None;
                    v.confirming = false;
                    let keyboard = v.keyboard_focus;
                    let reset = bindings_changed || v.page != page;
                    v.waiting.retain(|(choice, _)| {
                        !reset
                            && panel.rows.iter().any(|row| {
                                row.choice == Some(*choice)
                                    && (*choice != Choice::Nex("game-mode")
                                        || v.panel.rows.iter().any(|old| {
                                            old.choice == row.choice && old.checked == row.checked
                                        }))
                            })
                    });
                    if reset {
                        v.unconfirmed_device = None;
                        v.drag = None;
                        v.last_set = None;
                        v.level_feedback = None;
                        v.keyboard_focus = false;
                    } else {
                        v.drag = v.drag.and_then(|(rail, _, value)| {
                            panel
                                .rows
                                .iter()
                                .any(|r| r.choice == Some(Choice::Level(rail)) && r.level.is_some())
                                .then_some((rail, revision, value))
                        });
                        v.last_set = v.last_set.filter(|(rail, value, since)| {
                            since.elapsed() < Duration::from_millis(650)
                                && panel.rows.iter().any(|r| {
                                    r.choice == Some(Choice::Level(*rail))
                                        && r.level.is_some_and(|level| level != *value)
                                })
                        });
                    }
                    v.selected = menu_model::next_focus(
                        &panel.rows,
                        selected,
                        bindings_changed || v.page != page,
                    );
                    if v.page != page {
                        v.scroll = ScrollHandle::new();
                        if let (Some(from), Some(to)) = (v.page, page) {
                            v.change_route(from, to);
                            let back = from != Page::Home
                                && v.panel
                                    .rows
                                    .first()
                                    .is_some_and(|r| r.choice == Some(Choice::Navigate(to)));
                            if keyboard {
                                v.keyboard_focus = true;
                                v.selected = if back {
                                    panel
                                        .rows
                                        .iter()
                                        .position(|r| r.choice == Some(Choice::Navigate(from)))
                                } else {
                                    Some(0)
                                };
                                if back
                                    && (to != Page::Home
                                        || center::home_tiles(v.band.w, v.band.h, v.band.dpi)
                                            .is_none())
                                    && let Some(i) = v.selected
                                {
                                    v.scroll.scroll_to_item(i.saturating_sub(to.header_len()));
                                }
                            }
                        }
                    }
                    v.page = page;
                    v.tray_anchors.borrow_mut().retain(|slot, _| {
                        panel
                            .rows
                            .iter()
                            .any(|r| r.choice == Some(Choice::Tray(*slot, false)))
                    });
                    v.tray_images.retain(|slot, image| {
                        let keep = panel
                            .rows
                            .iter()
                            .any(|row| row.choice == Some(Choice::Tray(*slot, false)));
                        if !keep {
                            crate::overlay::gpui_artwork::remove_icon_assets(image.clone(), cx);
                        }
                        keep
                    });
                    for row in &panel.rows {
                        if let (Some(Choice::Tray(slot, _)), Some(icon)) =
                            (row.choice, &row.tray_icon)
                        {
                            v.tray_images.entry(slot).or_insert_with(|| {
                                Arc::new(gpui::Image::from_bytes(
                                    ImageFormat::Png,
                                    icon.as_ref().clone(),
                                ))
                            });
                        }
                    }
                    v.panel = panel;
                    v.revision = revision;
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
        }
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    })
    .detach();
}

#[cfg(test)]
mod gpui_native_menu_tests {
    use super::{Choice, Hit, Modifiers, allowed, menu_model, tab_direction, tray};
    use crate::overlay::model::OverlayEvent;

    #[test]
    fn bluetooth_icons_use_device_class_and_ignore_service_flags() {
        assert_eq!(super::bluetooth_icon(0x240418), "bar-headset.svg");
        assert_eq!(super::bluetooth_icon(0x0540), "bar-keyboard.svg");
        assert_eq!(super::bluetooth_icon(0x0580), "bar-pointer.svg");
        assert_eq!(super::bluetooth_icon(0), "bar-bluetooth.svg");
    }

    #[test]
    fn tab_uses_popup_row_navigation_without_consuming_system_chords() {
        let plain = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..plain
        };
        assert_eq!(tab_direction("tab", plain), Some(true));
        assert_eq!(tab_direction("tab", shift), Some(false));
        assert_eq!(tab_direction("down", plain), None);
        for modifiers in [
            Modifiers { alt: true, ..shift },
            Modifiers {
                control: true,
                ..plain
            },
            Modifiers {
                platform: true,
                ..plain
            },
        ] {
            assert_eq!(tab_direction("tab", modifiers), None);
        }

        let rows = [
            menu_model::Row::new("First", "", Some(Choice::Nex("settings"))),
            menu_model::Row::heading("Skip this"),
            menu_model::Row::new("Last", "", Some(Choice::Nex("game-mode"))),
        ];
        assert_eq!(
            menu_model::selectable(&rows, Some(0), tab_direction("tab", plain).unwrap()),
            Some(2)
        );
        assert_eq!(
            menu_model::selectable(&rows, Some(2), tab_direction("tab", shift).unwrap()),
            Some(0)
        );
    }

    #[test]
    fn settings_row_still_dispatches_the_safe_host_event_once() {
        let rows = menu_model::capture(Hit::Menu, false, &Default::default()).rows;
        assert_eq!(
            rows.iter().filter(|r| r.choice.is_some()).count(),
            tray::menu_entries(false)
                .into_iter()
                .filter(|r| r.on_bar || r.id == "open")
                .count()
        );
        assert!(allowed("open", false) && !allowed("not-a-real-row", true));
        let choice = rows
            .iter()
            .find(|r| r.choice == Some(Choice::Nex("settings")))
            .unwrap()
            .choice;
        let Some(Choice::Nex(id)) = choice else {
            panic!("expected settings")
        };
        assert!(allowed(id, false));
        let (tx, rx) = crossbeam_channel::unbounded();
        super::super::super::dispatch_bar_action(&tx, super::super::BarAction::Menu(id.into()));
        assert!(matches!(rx.try_recv(), Ok(OverlayEvent::OpenSettings)) && rx.try_recv().is_err());
        assert!(
            menu_model::capture(Hit::Menu, true, &Default::default())
                .rows
                .iter()
                .any(|r| r.checked && r.choice == Some(Choice::Nex("game-mode")))
        );
    }
}

#[cfg(test)]
mod gpui_controls_lease_tests {
    use super::{
        Arc, AtomicBool, AtomicIsize, Choice, Hit, Instant, Lease, Lifetime, Page, Rail, center,
        menu_model,
    };

    #[test]
    fn tray_context_requires_a_live_app_slot_in_the_presented_revision() {
        let (mut lease, _rx) = fixture(&Default::default());
        lease.page = None;
        lease.hit = Hit::Tray;
        lease.due = None;
        lease.projected.rows = vec![
            menu_model::Row::new("App", "", Some(Choice::Tray(2, false))),
            menu_model::Row::new("Hidden", "", Some(Choice::Overflow(3))),
        ];
        let revision = lease.revision;
        assert!(lease.offers(revision, Choice::Tray(2, true)));
        assert!(!lease.offers(revision, Choice::Tray(3, true)));
        lease.revision += 1;
        lease.projected.rows[0].choice = Some(Choice::Tray(98, false));
        assert!(!lease.offers(revision, Choice::Tray(2, true)));
        assert!(!lease.offers(lease.revision, Choice::Tray(2, false)));
        assert!(
            menu_model::next_focus(&lease.projected.rows, Some(Choice::Tray(2, false)), false)
                .is_none()
        );
    }

    fn fixture(machine: &crate::status::Status) -> (Lease, async_channel::Receiver<super::View>) {
        let (tx, rx) = async_channel::bounded(1);
        let lease = Lease {
            tray: None,
            lifetime: Arc::new(Lifetime {
                token: 17,
                live: AtomicBool::new(true),
                hwnd: AtomicIsize::new(0),
            }),
            close: tx,
            hit: Hit::Controls,
            anchor: Hit::Controls,
            page: Some(Page::Home),
            pending: None,
            history: Vec::new(),
            game_sent: None,
            revision: 0,
            sample_revision: 1,
            radio_id: None,
            home_radios: [Hit::Network, Hit::Bluetooth]
                .map(|h| menu_model::unique_radio(machine, h).map(|r| r.device_id.clone())),
            home_media: center::HomeMedia::default(),
            brightness_token: machine.brightness_generation,
            sound: Some(super::super::sound::Binding::new(machine)),
            calendar: None,
            last_dock_auto_hide: false,
            projected: Page::Home.panel(machine, false),
            due: Some(Instant::now()),
            previous: None,
            palette: (0, false, super::Material::Solid),
        };
        (lease, rx)
    }
    #[test]
    fn standalone_sound_popup_keeps_its_strip_anchor_when_returning_home() {
        let machine = crate::status::Status::default();
        let (mut lease, rx) = fixture(&machine);
        lease.anchor = Hit::Sound;
        lease.hit = Hit::Sound;
        lease.page = Some(Page::Outputs);
        lease.projected = Page::Outputs.panel(&machine, false);
        lease.due = None;
        lease.navigate(0, Page::Home);
        lease.refresh(false, false, &machine, 1).unwrap();
        assert_eq!((lease.root(), lease.hit), (Hit::Sound, Hit::Controls));
        assert_eq!(rx.try_recv().unwrap().page, Some(Page::Home));
    }
    #[test]
    fn switching_acrylic_and_glass_invalidates_the_popup_even_when_rgb_is_identical() {
        use super::super::{BarConfig, Clock, Model};
        use crate::{config::PanelBackground as B, overlay::model::Theme};
        let machine = crate::status::Status::default();
        let (mut lease, _) = fixture(&machine);
        for theme in [Theme::Dark, Theme::Light] {
            let sample = |background| {
                Model::capture(
                    &BarConfig {
                        enabled: true,
                        game_mode: false,
                        dock_auto_hide: false,
                        update: None,
                        background,
                        theme,
                    },
                    &machine,
                    Clock::default(),
                )
            };
            let acrylic = sample(B::Acrylic);
            let glass = sample(B::Glass);
            assert_eq!(acrylic.surface, glass.surface);
            assert!(
                matches!(acrylic.material, super::Material::Acrylic { dark, .. }
                if dark == (theme == Theme::Dark))
            );
            lease.palette = (acrylic.surface, false, acrylic.material);
            assert!(!lease.changed(&acrylic, false));
            assert!(lease.changed(&glass, false));
            // Scheduling a Glass popup is distinct from opening its optical
            // face. It starts covered, and may request Acrylic only after
            // the optical worker declines or finishes releasing its layer.
            assert!(matches!(glass.material, super::Material::Glass { .. }));
            let light = theme == Theme::Light;
            assert_eq!(glass.material.popup_style(light, false).0, B::Black);
            assert_eq!(glass.material.popup_style(light, true).0, B::Acrylic);
            lease.palette = (glass.surface, false, glass.material);
            assert!(!lease.changed(&glass, false));
            assert!(lease.changed(&acrylic, false));
            for mode in [B::Black, B::White] {
                assert_eq!(sample(mode).material, super::Material::Solid);
                assert!(lease.changed(&sample(mode), false));
            }
        }
    }

    #[test]
    fn unplugging_an_output_does_not_move_keyboard_focus_to_the_next_device() {
        use crate::{
            audio_mixer::{AudioDevice, checked::Flow},
            status::Status,
        };
        let device = |name: &str, active| AudioDevice {
            id: name.to_owned(),
            name: name.to_owned(),
            active,
        };
        let mut machine = Status {
            output_devices: vec![
                device("Speakers", true),
                device("Headphones", false),
                device("Monitor", false),
            ],
            ..Default::default()
        };
        let (mut lease, rx) = fixture(&machine);
        lease.due = None;
        lease.navigate(0, Page::Outputs);
        lease.refresh(false, false, &machine, 1).unwrap();
        let choice = Choice::Device {
            flow: Flow::Output,
            slot: 1,
        };
        let selected = Some(choice);
        let first = rx.try_recv().unwrap();
        let find = |view: &super::View| {
            view.panel
                .rows
                .iter()
                .find(|r| r.choice == selected)
                .unwrap()
                .label
                .clone()
        };
        assert_eq!(find(&first), "Headphones");
        machine.output_devices.remove(1);
        lease.refresh(false, false, &machine, 2).unwrap();
        let next = rx.try_recv().unwrap();
        assert_eq!(find(&next), "Monitor");
        assert!(lease.offers(next.revision, choice));
        assert!(!lease.offers(first.revision, choice));
        assert_eq!(
            super::menu_model::next_focus(&next.panel.rows, selected, next.bindings_changed),
            None
        );
    }

    #[test]
    fn home_receipts_allow_only_current_bound_controls() {
        use crate::{
            audio_mixer::AudioDevice,
            status::{Audio, RadioSwitch, Status},
        };
        let mut machine = Status {
            audio: Some(Audio {
                percent: 64,
                muted: false,
            }),
            output_devices: vec![AudioDevice {
                id: "speaker".into(),
                name: "Speakers".into(),
                active: true,
            }],
            brightness: Some(60),
            brightness_generation: 7,
            radios: vec![RadioSwitch {
                kind: "wifi",
                on: true,
                name: "Wi-Fi".into(),
                device_id: "wifi-1".into(),
                controllable: true,
            }],
            ..Default::default()
        };
        let (mut lease, rx) = fixture(&machine);
        lease.due = None;
        let radio = Choice::Radio {
            panel: Hit::Network,
            on: false,
        };
        assert!(lease.offers(0, radio));
        assert!(lease.offers(0, Choice::Level(Rail::Output)));
        assert!(lease.offers(0, Choice::Level(Rail::Brightness)));
        assert_eq!(lease.radio_receipt(Hit::Network), Some("wifi-1"));
        assert!(lease.radio_receipt(Hit::Bluetooth).is_none());
        machine.radios[0].device_id = "replacement".into();
        machine.output_devices.clear();
        machine.brightness_generation = 0;
        assert!(
            menu_model::radio_action(
                Hit::Network,
                Hit::Network,
                false,
                lease.radio_receipt(Hit::Network),
                &machine
            )
            .is_none()
        );
        lease.refresh(false, false, &machine, 2).unwrap();
        let next = rx.try_recv().unwrap();
        assert!(next.bindings_changed);
        assert!(!lease.offers(0, radio));
        assert!(!lease.offers(next.revision, Choice::Level(Rail::Output)));
        assert!(!lease.offers(next.revision, Choice::Level(Rail::Brightness)));
    }
    #[test]
    fn nested_audio_back_retraces_the_actual_path_and_rejects_stale_actions() {
        let machine = crate::status::Status::default();
        let (mut lease, rx) = fixture(&machine);
        lease.due = None;
        for (i, to) in [
            Page::Outputs,
            Page::Mixer,
            Page::Outputs,
            Page::Home,
            Page::Playing,
            Page::Home,
        ]
        .into_iter()
        .enumerate()
        {
            let rev = i as u64;
            lease.navigate(rev, to);
            assert_eq!(lease.pending, Some(to));
            lease.refresh(false, false, &machine, 1).unwrap();
            let view = rx.try_recv().unwrap();
            assert_eq!(view.page, Some(to));
            assert!(!lease.offers(rev, Choice::Navigate(to)));
            if to != Page::Home {
                let parent = if to == Page::Mixer {
                    Page::Outputs
                } else {
                    Page::Home
                };
                assert_eq!(view.panel.rows[0].choice, Some(Choice::Navigate(parent)));
            }
        }
        assert!(lease.history.is_empty());
    }

    #[test]
    fn game_toggle_waits_for_readback_and_does_not_close_the_menu() {
        let machine = crate::status::Status::default();
        let (mut lease, rx) = fixture(&machine);
        lease.hit = Hit::Menu;
        lease.page = None;
        lease.due = None;
        lease.projected = menu_model::capture(Hit::Menu, false, &machine);
        assert!(!lease.game_toggle(true));
        assert!(lease.game_toggle(false));
        assert!(!lease.game_toggle(false));
        lease.refresh(true, false, &machine, 1).unwrap();
        let updated = rx.try_recv().unwrap();
        assert!(
            updated
                .panel
                .rows
                .iter()
                .any(|r| r.choice == Some(Choice::Nex("game-mode")) && r.checked)
        );
        assert!(lease.game_toggle(true));
    }

    #[test]
    fn navigation_requires_a_live_offered_route_and_rebinds_one_lease_atomically() {
        let machine = crate::status::Status::default();
        let (mut lease, rx) = fixture(&machine);
        lease.navigate(0, Page::Mixer);
        assert_eq!(lease.pending, None);
        lease.due = None;
        lease.navigate(0, Page::Home);
        lease.navigate(8, Page::Mixer);
        assert_eq!(lease.pending, None);
        lease.navigate(0, Page::Outputs);
        lease.navigate(0, Page::Network);
        lease.refresh(false, false, &machine, 1).unwrap();
        assert_eq!((lease.root(), lease.hit), (Hit::Controls, Hit::Sound));
        assert!(lease.sound.is_some());
        assert!(!lease.offers(1, Choice::Level(Rail::Output)));
        // A full render queue cannot install new bindings behind old pixels.
        lease.navigate(1, Page::Home);
        lease.refresh(false, false, &machine, 1).unwrap();
        assert_eq!(lease.page, Some(Page::Outputs));
        assert!(lease.sound.is_some());
        let view = rx.try_recv().unwrap();
        assert_eq!((view.revision, view.page), (1, Some(Page::Outputs)));
        lease.refresh(false, false, &machine, 1).unwrap();
        assert_eq!(lease.token(), 17);
        assert_eq!(lease.page, Some(Page::Home));
        let home = rx.try_recv().unwrap();
        assert_eq!((home.revision, home.page), (2, Some(Page::Home)));
        // This empty fixture has the same audio binding and no physical
        // radio/brightness/media receipts on either page. The page change
        // still resets the view even when hardware bindings are identical.
        assert!(!home.bindings_changed);
        lease.navigate(2, Page::Display);
        lease.refresh(false, false, &machine, 1).unwrap();
        assert_eq!(lease.page, Some(Page::Display));
        assert!(lease.sound.is_none());
        assert!(rx.try_recv().unwrap().bindings_changed);
        lease.navigate(1, Page::Mixer);
        lease.navigate(3, Page::Network);
        assert_eq!(lease.pending, None);
        assert!(!lease.offers(2, Choice::DockAutoHide(true)));
        assert!(lease.offers(3, Choice::DockAutoHide(true)));
    }
}
