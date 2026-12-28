use crate::audio_mixer::checked::Flow;
use super::super::motion::{PICKER, Tween};
use super::super::{CachedIcon, LauncherType, Theme, ThemeMode};
use crate::overlay::bar::native::{
    Hit,
    calendar,
    clock,
    center::{Page, QuickAction},
    menu_model::{self, Choice, Panel, Rail},
};
use super::{Event, Frame, Proxy, model, send};
use crate::config::PanelBackground;
use crate::overlay::{
    gpui_acrylic::{Client, Layout, Surface},
    refraction::dock::{self, Declined, Face, Glass},
};
use crate::dock_snapshot::{DockAction, DockGroup, DockSnapshot, DockTarget};
use gpui::{
    AnyElement, Context, Div, MouseButton, SharedString, Stateful, Task, Window, div, img,
    prelude::*, px,
};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Library,
    Group(DockTarget),
    Open(DockTarget),
    Close(DockTarget),
}

#[derive(Clone)]
enum QuickTap {
    Choose(Choice),
    Request(super::quick::Request),
    Page(Page),
}

/// Exact Segoe Fluent Icons codepoints used by Smooth's quick settings.
mod fi {
    pub const BACK: char = '\u{E72B}';
    pub const RIGHT: char = '\u{E76C}';
    pub const LEFT: char = '\u{E76B}';
    pub const CLOSE: char = '\u{E711}';
    pub const CHECK: char = '\u{E73E}';
    pub const SEARCH: char = '\u{E721}';
    pub const APPS: char = '\u{E71D}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const SCREEN: char = '\u{E7F4}';
    pub const MOON: char = '\u{E708}';
    pub const RESTART: char = '\u{E777}';
    pub const SIGN_OUT: char = '\u{F3B1}';
    pub const POWER: char = '\u{E7E8}';
    pub const SETTINGS: char = '\u{E713}';
    pub const LOCK: char = '\u{E72E}';
    pub const WIFI: [char; 5] = ['\u{EB5E}', '\u{E872}', '\u{E873}', '\u{E874}', '\u{E701}'];
    pub const ETHERNET: char = '\u{E839}';
    pub const OFFLINE: char = '\u{F384}';
    pub const BLUETOOTH: char = '\u{E702}';
    pub const VOLUME: [char; 4] = ['\u{E992}', '\u{E993}', '\u{E994}', '\u{E995}'];
    pub const MUTE: char = '\u{E74F}';
    pub const BATTERY: [char; 11] = [
        '\u{E850}', '\u{E851}', '\u{E852}', '\u{E853}', '\u{E854}', '\u{E855}',
        '\u{E856}', '\u{E857}', '\u{E858}', '\u{E859}', '\u{E83F}',
    ];
    pub const CHARGING: [char; 11] = [
        '\u{E85A}', '\u{E85B}', '\u{E85C}', '\u{E85D}', '\u{E85E}', '\u{E85F}',
        '\u{E860}', '\u{E861}', '\u{E862}', '\u{E83E}', '\u{EA93}',
    ];
    pub const BELL: char = '\u{EA8F}';
    pub const MIC: char = '\u{E720}';
    pub const CAMERA: char = '\u{E722}';
    pub const SUN: char = '\u{E706}';
    pub const NIGHT: char = '\u{F08C}';
    pub const BRUSH: char = '\u{E771}';
    pub const PICTURE: char = '\u{E8B9}';
    pub const LEAF: char = '\u{EC0A}';
    pub const SPEED: char = '\u{EC4A}';
    pub const FOCUS: char = '\u{F272}';
    pub const HEADPHONES: char = '\u{E7F6}';
    pub const SPEAKER: char = '\u{E7F5}';
    pub const PICKER: char = '\u{EF3C}';
    pub const CAST: char = '\u{EC15}';
    pub const ACCESS: char = '\u{E776}';
    pub const CALENDAR: char = '\u{E787}';
    pub const UP: char = '\u{E70E}';
    pub const DOWN: char = '\u{E70D}';
}

fn fluent_glyph(code: char, size: f32, color: gpui::Rgba) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .font_family(crate::overlay::gpui_theme::LauncherType::icons_family())
        .font_weight(gpui::FontWeight::NORMAL)
        .text_size(px(size))
        // Slightly looser than the em box: a tight line height can clip the
        // top/bottom of Fluent icon glyphs inside GPUI's text layout.
        .line_height(px(size * 1.2))
        .text_color(color)
        .child(code.to_string())
}

pub(super) struct Dock {
    proxy: Proxy,
    icons: HashMap<String, CachedIcon>,
    frame: Frame,
    surface: Surface,
    glass: Glass,
    ink_transitions: [crate::overlay::gpui_theme::InkTransition; 2],
    acrylic_background: PanelBackground,
    material_status: Option<(&'static str, &'static str)>,
    menu: Option<String>,
    cycle: Option<super::switcher::Cycle>,
    thumbnail: super::thumbnail::Preview,
    menu_explicit: bool,
    picker_id: u64,
    pointer_watch: Option<Task<()>>,
    label: Option<(Control, Task<()>)>,
    hover_open: Option<(String, Task<()>)>,
    press: model::Press<Control>,
    announced: Option<(u32, i32, i32)>,
    motion: Option<Motion>,
    picker_motion: Option<Tween>,
    quick_open: bool,
    quick_page: Page,
    quick_machine: Option<crate::status::Status>,
    quick_auto_hide: bool,
    quick_binding: Option<super::quick::Binding>,
    quick_task: Option<(u32, Task<()>)>,
    quick_mixer: bool,
    pending_radio: Option<Hit>,
    quick_size: Option<Tween>,
    /// Page being replaced during a navigate crossfade, and its clock.
    /// Started with the same instant/duration as `quick_size` so content
    /// and panel height move together instead of cutting over.
    quick_prev_page: Option<Page>,
    quick_page_tween: Option<Tween>,
    quick_drag: Option<(Rail, u8)>,
    quick_calendar: crate::overlay::bar::native::calendar::Calendar,
    quick_clock: crate::overlay::bar::native::Clock,
    quick_clock_next: std::time::Instant,
    quick_game_mode: bool,
    brightness: crate::overlay::bar::brightness::Worker,
}

/// Running-app strip transition. The window is held at the larger
/// pre-transition envelope while the strip and its app slots settle.
struct Motion {
    width: model::WidthMotion,
    /// Previous track offset (DIP) per group path.
    from_x: HashMap<String, f32>,
    leaving: Vec<Leaving>,
    envelope: f32,
}

struct Leaving {
    group: DockGroup,
    icon: Option<CachedIcon>,
    x: f32,
}

impl Dock {
    pub(super) fn new(proxy: Proxy) -> Self {
        let (quick_clock, quick_clock_next) = clock::read(std::time::Instant::now());
        Self {
            proxy,
            icons: HashMap::new(),
            frame: Frame::default(),
            surface: Surface::default(),
            glass: dock::new_glass(),
            ink_transitions: Default::default(),
            acrylic_background: PanelBackground::Black,
            material_status: None,
            menu: None,
            cycle: None,
            thumbnail: Default::default(),
            menu_explicit: false,
            picker_id: 0,
            pointer_watch: None,
            label: None,
            hover_open: None,
            press: Default::default(),
            announced: None,
            motion: None,
            picker_motion: None,
            quick_open: false,
            quick_page: Page::Home,
            quick_machine: None,
            quick_auto_hide: false,
            quick_binding: None,
            quick_task: None,
            quick_mixer: false,
            pending_radio: None,
            quick_size: None,
            quick_prev_page: None,
            quick_page_tween: None,
            quick_drag: None,
            quick_calendar: crate::overlay::bar::native::calendar::Calendar::new(
                crate::overlay::bar::native::calendar::today(),
            ),
            quick_clock,
            quick_clock_next,
            quick_game_mode: false,
            brightness: crate::overlay::bar::brightness::Worker::new(),
        }
    }
    pub(super) fn update(&mut self, f: Frame, cx: &mut Context<Self>) -> (usize, usize, usize, Option<f32>, bool, f32) {
        let now = std::time::Instant::now();
        if now >= self.quick_clock_next {
            let (quick_clock, quick_clock_next) = clock::read(now);
            self.quick_clock = quick_clock;
            self.quick_clock_next = quick_clock_next;
        }
        let old_epoch = self.frame.epoch;
        let old_style = self.frame.style_revision;
        let had_picker = self.menu.is_some();
        let old_snapshot = self.frame.snapshot.clone();
        let old_paths: Vec<String> = old_snapshot.as_ref().map_or_else(Vec::new, |s| {
            s.groups.iter().map(|g| g.path.clone()).collect()
        });
        if self.frame.style_revision != f.style_revision {
            self.label = None;
            self.glass.stop();
            self.announced = None;
            self.finish_motion(cx);
        }
        let new_epoch = self.frame.epoch != f.epoch;
        let new_foreground = self.frame.foreground_revision != f.foreground_revision;
        let clicked_outside = model::picker_should_dismiss(
            self.picker_id,
            super::DISMISSED_PICKER.load(Ordering::Acquire),
        );
        // A click in another app changes focus, not the display source.
        // The measured plan below owns geometry and eligibility changes.
        if new_epoch {
            self.glass.stop();
            self.finish_motion(cx);
        }
        if new_epoch || new_foreground || clicked_outside {
            if new_epoch {
                self.clear_picker();
            } else {
                self.choose(None, cx);
            }
            self.press = Default::default();
            self.announced = None;
        }
        let groups = f.snapshot.as_ref().map_or(&[][..], |s| s.groups.as_slice());
        if self
            .menu
            .as_ref()
            .is_some_and(|path| !groups.iter().any(|g| &g.path == path))
        {
            self.clear_picker();
            self.press = Default::default();
        }
        let same_images = match (&self.frame.snapshot, &f.snapshot) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let mut leftovers: Vec<(String, CachedIcon)> = Vec::new();
        if !same_images {
            if let Some((Control::Group(target), _)) = &self.label
                && !groups.iter().any(|g| g.windows.len() == 1 && g.windows[0].target == *target)
            {
                self.label = None;
            }
            self.announced = None;
            let mut old = std::mem::take(&mut self.icons);
            for group in groups {
                if let Some(bytes) = &group.artwork {
                    let light = group.artwork_light.as_ref();
                    let icon = if old
                        .get(&group.path)
                        .is_some_and(|i| i.matches(bytes, light))
                    {
                        old.remove(&group.path).unwrap()
                    } else {
                        CachedIcon::new(bytes, light)
                    };
                    self.icons.insert(group.path.clone(), icon);
                }
            }
            leftovers = old.into_iter().collect();
        }
        let count = groups.len();
        self.update_cycle(groups, f.epoch);
        let max_rows = groups
            .iter()
            .map(|g| g.windows.len() + g.menu_actions(true).count())
            .max()
            .unwrap_or(0);
        let rows = if self.cycle.is_some() {
            super::thumbnail::ROWS
        } else {
            groups
                .iter()
                .find(|g| Some(&g.path) == self.menu.as_ref())
                .map_or(0, |g| g.windows.len() + g.menu_actions(self.menu_explicit).count())
        };
        let new_paths: Vec<String> = groups.iter().map(|g| g.path.clone()).collect();
        let changed = old_paths != new_paths;
        // Every face follows the animated strip: Solid and clipped Acrylic
        // redraw it, while live Glass re-clips its sheet in place from the
        // retained backdrop frame on each sampled width (no fallback frame).
        let can_animate = changed
            && crate::overlay::platform::animations_enabled()
            && !had_picker
            && rows == 0
            && super::granted(f.epoch)
            && old_epoch == f.epoch
            && old_style == f.style_revision
            && !old_paths.is_empty();
        if can_animate {
            self.finish_motion(cx);
            self.start_motion(&old_paths, &new_paths, old_snapshot.as_deref(), leftovers, cx);
        } else {
            for (_, icon) in leftovers {
                icon.release(cx);
            }
            if changed || rows > 0 || !super::granted(f.epoch) {
                self.finish_motion(cx);
            }
        }
        if rows > 0 {
            self.finish_motion(cx);
        }
        let hold = self.motion.as_ref().map(|m| m.envelope);
        self.frame = f;
        self.spawn_quick_refresh(cx);
        // Revocation (token zero) matters as much as a successful read.
        self.brightness.update(super::HWND_NATIVE.load(Ordering::Acquire), self.quick_open, false);
        let quick_rows: f32 = if self.quick_open {
            let reading = self.brightness.reading();
            let dragging_brightness = self
                .quick_drag
                .is_some_and(|(rail, _)| rail == Rail::Brightness);
            if !dragging_brightness
                && let Some(machine) = &mut self.quick_machine
                && (machine.brightness != reading.level || machine.brightness_generation != reading.token)
            {
                machine.brightness = reading.level;
                machine.brightness_generation = reading.token;
            }
            let now = std::time::Instant::now();
            if let Some(motion) = self.quick_size {
                let (value, done) = motion.sample(now);
                if done {
                    self.quick_size = None;
                    self.quick_target_height()
                } else {
                    value
                }
            } else {
                self.quick_target_height()
            }
        } else {
            0.
        };
        cx.notify();
        (
            count,
            if self.quick_open { 1 } else { rows },
            max_rows,
            hold,
            self.cycle.is_some(),
            quick_rows,
        )
    }

    fn start_motion(
        &mut self,
        old_paths: &[String],
        new_paths: &[String],
        old_snapshot: Option<&DockSnapshot>,
        leftovers: Vec<(String, CachedIcon)>,
        cx: &mut Context<Self>,
    ) {
        let from_strip = model::strip_width(old_paths.len());
        let to_strip = model::strip_width(new_paths.len());
        let from_x: HashMap<String, f32> = old_paths
            .iter()
            .enumerate()
            .map(|(index, path)| (path.clone(), model::slot_offset(index)))
            .collect();
        let mut icons: HashMap<String, CachedIcon> = leftovers.into_iter().collect();
        let leaving: Vec<Leaving> = old_snapshot.map_or_else(Vec::new, |snapshot| {
            old_paths
                .iter()
                .enumerate()
                .filter(|(_, path)| !new_paths.contains(path))
                .filter_map(|(index, path)| {
                    let group = snapshot.groups.iter().find(|g| &g.path == path)?.clone();
                    Some(Leaving {
                        group,
                        icon: icons.remove(path),
                        x: model::slot_offset(index),
                    })
                })
                .collect()
        });
        for (_, icon) in icons {
            icon.release(cx);
        }
        self.motion = Some(Motion {
            width: model::WidthMotion {
                from: from_strip,
                to: to_strip,
                started: std::time::Instant::now(),
            },
            from_x,
            leaving,
            envelope: from_strip.max(to_strip),
        });
    }

    /// Settle any transition immediately, releasing the artwork it kept.
    fn finish_motion(&mut self, cx: &mut Context<Self>) {
        if let Some(motion) = self.motion.take() {
            for leaving in motion.leaving {
                if let Some(icon) = leaving.icon {
                    icon.release(cx);
                }
            }
        }
    }

    pub(super) fn stop_lens(&mut self) { self.clear_picker(); self.glass.stop(); }

    fn update_cycle(&mut self, groups: &[DockGroup], epoch: u32) {
        use super::switcher::{self, Cycle, Input};
        let group_for = |target| groups.iter().find(|g| g.windows.iter().any(|w| w.target == target));
        for input in switcher::pending(epoch) {
            match input {
                Input::Start(reverse) => {
                    self.clear_picker();
                    let Some(cycle) = Cycle::start(groups, reverse) else { continue };
                    self.cycle = Some(cycle);
                    self.picker_motion = crate::overlay::platform::animations_enabled()
                        .then(|| Tween::new(0., 1., std::time::Instant::now(), PICKER));
                    self.menu_explicit = true;
                    self.picker_id = super::new_picker();
                }
                Input::Step(reverse) => {
                    if let Some(cycle) = &mut self.cycle {
                        cycle.advance(reverse, |target| group_for(target).is_some());
                    }
                }
                Input::Finish(commit) => {
                    if let Some(cycle) = &self.cycle {
                        let target = cycle.selected();
                        if commit && group_for(target).is_some() {
                            send(&self.proxy, Event::Action(epoch, target, DockAction::Activate));
                        }
                        self.clear_picker();
                    }
                }
            }
        }
        if let Some(cycle) = &self.cycle {
            let target = cycle.selected();
            if let Some(group) = group_for(target) {
                self.menu = Some(group.path.clone());
                self.thumbnail.select(target);
            } else {
                self.clear_picker();
            }
        }
    }

    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        self.glass.stop();
        self.clear_picker();
        self.quick_machine = None;
        self.quick_task = None;
        self.finish_motion(cx);
        super::hwnd::set_drawn_strip(None);
        for (_, icon) in self.icons.drain() {
            icon.release(cx)
        }
    }
    fn clear_picker(&mut self) {
        self.cycle = None;
        self.thumbnail = Default::default();
        self.label = None;
        self.hover_open = None;
        super::forget_picker(std::mem::take(&mut self.picker_id));
        self.menu = None;
        self.menu_explicit = false;
        self.pointer_watch = None;
        self.picker_motion = None;
        self.quick_open = false;
        self.quick_binding = None;
        self.quick_size = None;
        self.quick_prev_page = None;
        self.quick_page_tween = None;
        self.quick_drag = None;
    }
    fn choose(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.cycle.is_some() {
            self.clear_picker();
            super::wake_if_open();
        }
        if self.quick_open {
            if path.is_none() {
                self.close_quick(cx);
            } else {
                self.finish_quick_close();
                super::wake_if_open();
            }
        }
        self.label = None;
        self.hover_open = None;
        let closing = self.picker_motion.is_some_and(|m| m.to == 0.);
        if (self.menu == path && !closing) || (path.is_none() && closing) {
            return;
        }
        let now = std::time::Instant::now();
        let current = self.picker_motion.map_or(if self.menu.is_some() { 1. } else { 0. }, |m| m.sample(now).0);
        if path.is_none() {
            if crate::overlay::platform::animations_enabled()
                && self.menu.is_some()
                && super::granted(self.frame.epoch)
            {
                self.picker_motion = Some(Tween::new(current, 0., now, PICKER));
                self.pointer_watch = None;
                self.press = Default::default();
                cx.notify();
                return;
            }
            self.clear_picker();
        } else {
            self.picker_motion = (crate::overlay::platform::animations_enabled() && current < 1.)
                .then(|| Tween::new(current, 1., now, PICKER));
            self.menu = path;
            self.picker_id = super::new_picker();
            if !self.menu_explicit && self.pointer_watch.is_none() {
                let epoch = self.frame.epoch;
                self.pointer_watch = Some(cx.spawn(async move |this, cx| {
                    let mut exit = model::PickerExit::default();
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                        let keep = this
                            .update(cx, |dock, cx| {
                                if dock.frame.epoch != epoch || dock.menu.is_none() {
                                    return false;
                                }
                                let inside = super::hwnd::pointer_inside(
                                    super::HWND_NATIVE.load(Ordering::Acquire),
                                );
                                if !super::granted(epoch)
                                    || exit.expired(std::time::Instant::now(), inside)
                                {
                                    dock.choose(None, cx);
                                    return false;
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }));
            }
        }
        super::wake_if_open();
        cx.notify();
    }
    fn toggle_quick(&mut self, cx: &mut Context<Self>) {
        if self.quick_open {
            self.close_quick(cx);
        } else {
            self.open_quick(cx);
        }
    }

    fn open_quick(&mut self, cx: &mut Context<Self>) {
        self.open_quick_page(Page::Home, cx);
    }

    fn open_quick_page(&mut self, page: Page, cx: &mut Context<Self>) {
        // Reopening during a close tween retargets from the surface's
        // current size instead of snapping back to the pill rect first.
        let now = std::time::Instant::now();
        let start = if self.quick_open {
            self.picker_motion.map_or(1., |m| m.sample(now).0)
        } else {
            0.
        };
        self.clear_picker();
        self.quick_open = true;
        self.quick_page = page;
        self.quick_mixer = false;
        self.quick_calendar.refresh(calendar::today());
        let (quick_clock, quick_clock_next) = clock::read(now);
        self.quick_clock = quick_clock;
        self.quick_clock_next = quick_clock_next;
        if let Some(machine) = &self.quick_machine {
            self.quick_binding = Some(super::quick::Binding::new(machine));
        }
        self.picker_motion = crate::overlay::platform::animations_enabled()
            .then(|| Tween::new(start, 1., now, PICKER));
        self.picker_id = super::new_picker();
        self.press = Default::default();
        self.start_quick_reads(self.frame.epoch, false, cx);
        // Update placement/glass immediately; do not wait for the next status
        // or Dock snapshot wake, which made every open after the first feel
        // delayed.
        super::wake_if_open();
        cx.notify();
    }

    fn close_quick(&mut self, cx: &mut Context<Self>) {
        if !self.quick_open {
            return;
        }
        // An outside click leaves DISMISSED_PICKER set until the picker is
        // forgotten, so every update during the close animation asks to
        // close again. Restarting the tween each time kept the UI looping
        // forever; once a close is in flight, let it finish.
        if self.picker_motion.is_some_and(|m| m.to == 0.) {
            return;
        }
        let now = std::time::Instant::now();
        let current = self.picker_motion.map_or(1., |m| m.sample(now).0);
        if crate::overlay::platform::animations_enabled() && super::granted(self.frame.epoch) {
            self.picker_motion = Some(Tween::new(current, 0., now, PICKER));
            super::wake_if_open();
            cx.notify();
        } else {
            self.finish_quick_close();
            super::wake_if_open();
        }
    }

    fn finish_quick_close(&mut self) {
        self.quick_open = false;
        self.quick_binding = None;
        self.picker_motion = None;
        self.quick_size = None;
        self.quick_prev_page = None;
        self.quick_page_tween = None;
        self.quick_drag = None;
        super::forget_picker(std::mem::take(&mut self.picker_id));
    }

    fn quick_target_height(&self) -> f32 {
        super::quick::page_height(self.quick_page, self.quick_machine.as_ref(), self.quick_auto_hide)
    }

    fn quick_shown_height(&self) -> f32 {
        self.quick_size.map_or_else(|| self.quick_target_height(), |m| m.sample(std::time::Instant::now()).0)
    }

    /// One quick page's body. Factored out so a navigate can render the
    /// outgoing page under the incoming one during their crossfade.
    fn quick_body(&self, page: Page, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        match &self.quick_machine {
            Some(machine) => match page {
                Page::Home => self.quick_main(machine, t, cx),
                Page::Network => self.quick_network(machine, t, cx),
                Page::Bluetooth => self.quick_bluetooth(machine, t, cx),
                Page::Outputs => self.quick_sound(machine, t, cx),
                Page::Power => self.quick_power(machine, t, cx),
                Page::Calendar => self.quick_calendar(t, cx),
                Page::Menu => self.quick_menu(t, cx),
                _ => {
                    let panel = page.panel(machine, self.quick_auto_hide);
                    self.quick_rows(&panel, t, cx)
                }
            },
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(t.text_dim)
                .child("Loading…")
                .into_any_element(),
        }
    }

    /// Machine reads stay off the GPUI thread while the Dock is presented;
    /// the pill shows network/volume/battery at rest and the panel snaps
    /// open against a recent reading.
    fn spawn_quick_refresh(&mut self, cx: &mut Context<Self>) {
        let epoch = self.frame.epoch;
        if !super::granted(epoch)
            || self.quick_task.as_ref().is_some_and(|(e, _)| *e == epoch)
        {
            return;
        }
        self.start_quick_reads(epoch, false, cx);
    }

    // Replacing the periodic task cancels any older read that could arrive
    // after a click. Allow the serial OS worker to publish before sampling.
    fn start_quick_reads(&mut self, epoch: u32, after_action: bool, cx: &mut Context<Self>) {
        self.quick_task = Some((epoch, cx.spawn(async move |this, cx| {
            if after_action {
                cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
            }
            loop {
                let Ok(open) = this.update(cx, |dock, _| dock.quick_open) else { break };
                let (mut machine, config) = cx
                    .background_executor()
                    .spawn(async move {
                        let machine = crate::status::read_for_dock();
                        let config = open.then(|| crate::config::load(None).ok()).flatten()
                            .map(|c| (c.dock_auto_hide, c.game_mode_enabled));
                        (machine, config)
                    })
                    .await;
                let keep = this
                    .update(cx, |dock, cx| {
                        if dock.frame.epoch != epoch || !super::granted(epoch) {
                            return false;
                        }
                        if dock.quick_drag.is_some() {
                            return true;
                        }
                        if let Some((auto_hide, game_mode)) = config {
                            dock.quick_auto_hide = auto_hide;
                            dock.quick_game_mode = game_mode;
                        }
                        dock.pending_radio = None;
                        if dock.quick_open {
                            let reading = dock.brightness.reading();
                            machine.brightness = reading.level;
                            machine.brightness_generation = reading.token;
                            dock.quick_binding = Some(super::quick::Binding::new(&machine));
                        } else if dock.quick_machine.as_ref() == Some(&machine) {
                            return true;
                        }
                        dock.quick_machine = Some(machine);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
            }
        })));
    }

    fn quick_choose(&mut self, choice: Option<Choice>, cx: &mut Context<Self>) {
        let epoch = self.frame.epoch;
        if !super::granted(epoch) {
            return;
        }
        match choice {
            Some(Choice::Navigate(page)) => {
                // A page change resizes the panel inside the reserved client;
                // it must never reset the open/close morph. Animate the page
                // height on its own tween and keep the panel open. The
                // outgoing page crossfades on the same clock/duration, so
                // content and panel height stay in sync instead of cutting.
                let from = self.quick_shown_height();
                let prev_page = self.quick_page;
                self.quick_page = page;
                let to = self.quick_target_height();
                let now = std::time::Instant::now();
                let animate = crate::overlay::platform::animations_enabled();
                self.quick_size = (animate && (to - from).abs() > 0.5)
                    .then(|| Tween::new(from, to, now, PICKER));
                if animate && prev_page != page {
                    self.quick_prev_page = Some(prev_page);
                    self.quick_page_tween = Some(Tween::new(0., 1., now, PICKER));
                } else {
                    self.quick_prev_page = None;
                    self.quick_page_tween = None;
                }
                super::wake_if_open();
                cx.notify();
            }
            Some(Choice::Level(_)) => {}
            Some(choice) => {
                let (Some(machine), Some(binding)) =
                    (&self.quick_machine, &self.quick_binding)
                else {
                    return;
                };
                if let Some(req) = super::quick::request_for(choice, machine, binding) {
                    self.quick_tap(QuickTap::Request(req), cx);
                }
            }
            None => {}
        }
    }

    fn quick_slider(
        &self,
        index: usize,
        label: &str,
        level: u8,
        rail: Rail,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = std::rc::Rc::new(std::cell::Cell::new((0f32, 0f32)));
        let painted = bounds.clone();
        let epoch = self.frame.epoch;
        div()
            .id(SharedString::from(format!("quick-slider-{index}")))
            .flex_none()
            .w_full()
            .h(px(model::ROW))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .child(
                div()
                    .w(px(104.))
                    .flex_none()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .h(px(6.))
                    .rounded_full()
                    .bg(t.divider)
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(level as f32 / 100.))
                            .rounded_full()
                            .bg(t.accent),
                    )
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |b, _, _, _| {
                                painted.set((f32::from(b.left()), f32::from(b.right())));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            .child(
                div()
                    .w(px(30.))
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(t.text_dim)
                    .text_right()
                    .child(format!("{level}%")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if !super::granted(epoch) {
                        return;
                    }
                    let (left, right) = bounds.get();
                    if right <= left {
                        return;
                    }
                    let value = (((f32::from(event.position.x) - left) / (right - left)) * 100.)
                        .round()
                        .clamp(0., 100.) as u8;
                    this.quick_set_level(rail, value, cx);
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }

    fn quick_set_level(&mut self, rail: Rail, value: u8, cx: &mut Context<Self>) {
        let epoch = self.frame.epoch;
        if !super::granted(epoch) {
            return;
        }
        if rail == Rail::Brightness {
            let token = self
                .quick_machine
                .as_ref()
                .map_or(0, |m| m.brightness_generation);
            self.brightness
                .set(super::HWND_NATIVE.load(Ordering::Acquire), token, value);
            if let Some(machine) = &mut self.quick_machine {
                machine.brightness = Some(value);
            }
            cx.notify();
            return;
        }
        if let (Some(machine), Some(binding)) = (&self.quick_machine, &self.quick_binding)
            && let Some(req) = super::quick::level_request(machine, binding, rail, value)
        {
            // Never infer an unmute from a level change, including mic gain.
            self.quick_tap(QuickTap::Request(req), cx);
        }
    }

    /// Drag locally and commit one validated change on release.
    fn q_track(
        &self,
        level: u8,
        rail: Rail,
        muted: bool,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = std::rc::Rc::new(std::cell::Cell::new((0f32, 0f32)));
        let painted = bounds.clone();
        let down_bounds = bounds.clone();
        let move_bounds = bounds.clone();
        let value = level as f32 / 100.;
        let fill = if muted { t.text_dim } else { t.accent };
        let knob = if muted {
            t.text_dim
        } else {
            gpui::rgb(0xffffff)
        };
        div()
            .relative()
            .flex_1()
            .h(px(24.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                div()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(t.divider)
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(value))
                            .rounded_full()
                            .bg(fill),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(gpui::relative(value))
                    .ml(px(-8.))
                    .top(px(4.))
                    .size(px(16.))
                    .rounded_full()
                    .bg(knob)
                    .border_1()
                    .border_color(if muted { t.divider } else { t.accent }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |b, _, _, _| {
                        painted.set((f32::from(b.left()), f32::from(b.right())));
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    let (left, right) = down_bounds.get();
                    if right <= left {
                        return;
                    }
                    let value = (((f32::from(event.position.x) - left) / (right - left)) * 100.)
                        .round()
                        .clamp(0., 100.) as u8;
                    this.quick_drag = Some((rail, value));
                    this.quick_set_level_local(rail, value);
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(
                move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    if !this.quick_drag.is_some_and(|(r, _)| r == rail) {
                        return;
                    }
                    let (left, right) = move_bounds.get();
                    if right <= left {
                        return;
                    }
                    let value = (((f32::from(event.position.x) - left) / (right - left)) * 100.)
                        .round()
                        .clamp(0., 100.) as u8;
                    this.quick_drag = Some((rail, value));
                    this.quick_set_level_local(rail, value);
                    cx.notify();
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some((r, value)) = this.quick_drag.take() {
                        if r == rail {
                            this.quick_set_level(r, value, cx);
                        } else {
                            this.quick_drag = Some((r, value));
                        }
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some((r, value)) = this.quick_drag.take() {
                        if r == rail {
                            this.quick_set_level(r, value, cx);
                        } else {
                            this.quick_drag = Some((r, value));
                        }
                    }
                }),
            )
            .into_any_element()
    }

    fn quick_set_level_local(&mut self, rail: Rail, value: u8) {
        let Some(machine) = &mut self.quick_machine else {
            return;
        };
        match rail {
            Rail::Brightness => machine.brightness = Some(value),
            Rail::Output => {
                if let Some(audio) = &mut machine.audio {
                    audio.percent = value;
                }
            }
            Rail::Input => {
                if let Some(audio) = &mut machine.microphone {
                    audio.percent = value;
                }
            }
            Rail::Session(i) => {
                if let Some(audio) = machine.app_volumes.get_mut(usize::from(i)) {
                    audio.percent = value;
                }
            }
        }
    }

    fn q_header(
        &self,
        title: &str,
        toggle: Option<(bool, Choice)>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut head = div()
            .flex_none()
            .w_full()
            .h(px(36.))
            .flex()
            .items_center()
            .child(
                div()
                    .id("quick-back")
                    .size(px(34.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover_strong))
                    .child(fluent_glyph(fi::BACK, 16., t.text))
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                        this.quick_choose(Some(Choice::Navigate(Page::Home)), cx);
                        cx.stop_propagation();
                    })),
            )
            .child(div().w(px(8.)).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            );
        if let Some((on, choice)) = toggle {
            head = head.child(
                div()
                    .id("quick-toggle")
                    .w(px(46.))
                    .h(px(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(3.))
                    .rounded_full()
                    .bg(if on { t.accent } else { t.divider })
                    .when(on, |s| s.justify_end())
                    .cursor_pointer()
                    .child(div().size(px(20.)).rounded_full().bg(gpui::rgb(0xffffff)))
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.quick_choose(Some(choice), cx);
                        cx.stop_propagation();
                    })),
            );
        }
        head.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn q_wide(
        &self,
        glyph: char,
        title: &str,
        sub: &str,
        on: bool,
        act: Choice,
        more: Option<Page>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Inner tile width: (384 - 2 border - 32 body padding - 8 gap) / 2
        // = 171; minus 2*10 tile padding = 151. With the 36px icon circle,
        // two 8px gaps and the 18px chevron, the text column gets 81px
        // (107px without a chevron). Explicit widths keep GPUI's truncate
        // measurement from collapsing to 0.
        let text_w = if more.is_some() { 81. } else { 107. };
        let mut fill = t.accent;
        fill.a = 0.24;
        let mut hover_active = t.accent;
        hover_active.a = 0.36;
        let hover_bg = if on { hover_active } else { t.hover_strong };
        let mut press_active = t.accent;
        press_active.a = 0.46;
        let press_bg = if on { press_active } else { t.pressed };
        let mut tile = div()
            .id(SharedString::from(format!("quick-tile-{title}")))
            .flex_1()
            .h(px(62.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .rounded(px(17.))
            .bg(if on { fill } else { t.hover })
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(press_bg))
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if on { t.accent } else { t.divider })
                    .child(fluent_glyph(
                        glyph,
                        16.,
                        if on { t.accent_fg } else { t.text },
                    )),
            )
            .child(
                div()
                    .w(px(text_w))
                    .flex_none()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title.to_owned()),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(if on { t.text } else { t.text_dim })
                            .child(sub.to_owned()),
                    ),
            )
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                this.quick_choose(Some(act), cx);
                cx.stop_propagation();
            }));
        if let Some(page) = more {
            tile = tile.child(
                div()
                    .id(SharedString::from(format!("quick-more-{title}")))
                    .w(px(30.))
                    .h(px(42.))
                    .ml(px(-6.))
                    .mr(px(-6.))
                    .flex_none()
                    .rounded(px(10.))
                    .hover(|s| s.bg(t.hover_strong))
                    .active(|s| s.bg(t.pressed))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(fluent_glyph(fi::RIGHT, 11., t.text_dim))
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.quick_choose(Some(Choice::Navigate(page)), cx);
                        cx.stop_propagation();
                    })),
            );
        }
        tile.into_any_element()
    }

    fn quick_tap(&mut self, tap: QuickTap, cx: &mut Context<Self>) {
        let epoch = self.frame.epoch;
        if !super::granted(epoch) {
            return;
        }
        match tap {
            QuickTap::Choose(choice) => self.quick_choose(Some(choice), cx),
            QuickTap::Page(page) => self.quick_choose(Some(Choice::Navigate(page)), cx),
            QuickTap::Request(req) => {
                let external = req.external();
                use super::quick::Request;
                match &req {
                    Request::Radio { panel, .. } => {
                        if self.pending_radio.is_some() {
                            return;
                        }
                        self.pending_radio = Some(*panel);
                    }
                    Request::DockAutoHide(on) => self.quick_auto_hide = *on,
                    _ => {}
                }
                let refresh = matches!(req, Request::Audio(_) | Request::Radio { .. } | Request::Wifi(_));
                send(&self.proxy, Event::Quick(epoch, req));
                if refresh {
                    self.start_quick_reads(epoch, true, cx);
                }
                if external {
                    self.close_quick(cx);
                } else {
                    cx.notify();
                }
            }
        }
    }

    fn q_small(
        &self,
        glyph: char,
        label: &str,
        lit: Option<bool>,
        tap: QuickTap,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lit = lit == Some(true);
        let mut hover_bg = t.accent;
        hover_bg.a = 0.85;
        let hover_bg = if lit { hover_bg } else { t.hover_strong };
        let press_bg = if lit { t.accent } else { t.pressed };
        div()
            .id(SharedString::from(format!("quick-small-{label}")))
            .flex_1()
            .h(px(66.))
            .flex()
            .flex_col()
            .items_center()
            .rounded(px(15.))
            .bg(if lit { t.accent } else { t.hover })
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.bg(press_bg))
            .child(
                div()
                    .flex_none()
                    .h(px(38.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(fluent_glyph(
                        glyph,
                        17.,
                        if lit { t.accent_fg } else { t.text },
                    )),
            )
            .child(
                div()
                    .flex_none()
                    // Small tile width is (350 - 3*8) / 4 = 81.5 DIP; keep a
                    // margin so GPUI truncate never receives a 0-width measure.
                    .w(px(79.))
                    .flex_none()
                    .text_center()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(if lit { t.accent_fg } else { t.text_dim })
                    .child(label.to_owned()),
            )
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                this.quick_tap(tap.clone(), cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    fn q_button(
        &self,
        label: &str,
        choice: Choice,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("quick-button-{label}")))
            .flex_none()
            .w_full()
            .h(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(12.))
            .bg(t.hover)
            .cursor_pointer()
            .hover(|s| s.bg(t.hover_strong))
            .active(|s| s.bg(t.pressed))
            .text_size(px(13.))
            .child(label.to_owned())
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                this.quick_choose(Some(choice), cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    fn q_sessions(&self, machine: &crate::status::Status, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut col = div().flex().flex_col().w_full().flex_none();
        if machine.app_volumes.is_empty() {
            return div()
                .h(px(40.))
                .flex()
                .items_center()
                .px(px(4.))
                .text_size(px(13.))
                .text_color(t.text_dim)
                .child("Nothing is playing")
                .into_any_element();
        }
        for (i, app) in machine.app_volumes.iter().enumerate().take(24) {
            let rail = Rail::Session(i as u8);
            let muted = app.muted;
            col = col.child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(56.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .id(SharedString::from(format!("quick-session-mute-{i}")))
                                    .size(px(30.))
                                    .flex_none()
                                    .rounded(px(9.))
                                    .bg(t.hover)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.hover_strong))
                                    .child(fluent_glyph(
                                        if muted { fi::MUTE } else { fi::SPEAKER },
                                        16.,
                                        if muted { t.text_dim } else { t.text },
                                    ))
                                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                                        this.quick_choose(
                                            Some(Choice::AudioMute { rail, was: muted }),
                                            cx,
                                        );
                                        cx.stop_propagation();
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(menu_model::shown(&app.name)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(t.text_dim)
                                    .child(if muted { "Muted".into() } else { format!("{}%", app.percent) }),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .px(px(4.))
                            .child(self.q_track(app.percent, rail, muted, t, cx)),
                    ),
            );
        }
        col.into_any_element()
    }

    fn quick_main(&self, machine: &crate::status::Status, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let epoch = self.frame.epoch;
        let dark = self.frame.mode.unwrap_or(ThemeMode::Dark) == ThemeMode::Dark;
        let wifi_radio = menu_model::unique_radio(machine, Hit::Network);
        let ethernet = machine
            .networks
            .iter()
            .any(|n| n.kind == "ethernet" && n.connected);
        let wifi_name = machine
            .wifi_networks
            .iter()
            .find(|n| n.connected)
            .map(|n| n.ssid.clone())
            .or_else(|| {
                machine
                    .networks
                    .iter()
                    .find(|n| n.kind == "wifi")
                    .and_then(|n| n.ssid.clone())
            });
        let wifi_icon = wifi_glyph(
            machine
                .wifi_networks
                .iter()
                .find(|n| n.connected)
                .map(|n| n.signal),
        );
        let (wifi_title, wifi_sub, wifi_on, wifi_icon) = if ethernet {
            (
                "Network",
                "Ethernet",
                machine.network,
                fi::ETHERNET,
            )
        } else if wifi_radio.is_some_and(|r| r.on) {
            (
                "Wi-Fi",
                wifi_name.as_deref().unwrap_or("Not connected"),
                true,
                wifi_icon,
            )
        } else if wifi_radio.is_some() {
            ("Wi-Fi", "Off", false, fi::WIFI[0])
        } else {
            (
                "Network",
                wifi_name.as_deref().unwrap_or("Not connected"),
                machine.network,
                network_glyph(machine),
            )
        };
        let wifi_act = if wifi_radio.is_some_and(|r| machine.radio_change_failed(r)) {
            Choice::WifiSettings
        } else if ethernet {
            Choice::Navigate(Page::Network)
        } else {
            wifi_radio.map_or(Choice::Navigate(Page::Network), |r| Choice::Radio {
                panel: Hit::Network,
                on: !r.on,
            })
        };
        let bt_radio = menu_model::unique_radio(machine, Hit::Bluetooth);
        let bt_sub = match bt_radio {
            None => "Not available",
            Some(r) if !r.on => "Off",
            Some(_) => machine
                .bluetooth_devices
                .iter()
                .find(|d| d.connected)
                .map(|d| d.name.as_str())
                .unwrap_or("On"),
        };
        let bt_on = bt_radio.is_some_and(|r| r.on);
        let bt_act = if bt_radio.is_some_and(|r| machine.radio_change_failed(r)) {
            Choice::Windows(Hit::Bluetooth)
        } else {
            bt_radio.map_or(Choice::Navigate(Page::Bluetooth), |r| Choice::Radio {
                panel: Hit::Bluetooth,
                on: !r.on,
            })
        };
        let output = machine.output_devices.iter().find(|d| d.active);
        let headset = output.is_some_and(|d| {
            let name = d.name.to_ascii_lowercase();
            ["headphone", "headset", "earbud", "airpods", "earphone"]
                .iter()
                .any(|word| name.contains(word))
        });
        let sound_glyph = if headset { fi::HEADPHONES } else { fi::SPEAKER };
        let muted = machine.audio.is_some_and(|a| a.muted);
        let can_adjust = self.quick_binding.as_ref().is_some_and(|b| b.has_default(Flow::Output))
            && machine.audio.is_some();
        let sound_act = match machine.audio.filter(|_| can_adjust) {
            Some(a) => Choice::AudioMute {
                rail: Rail::Output,
                was: a.muted,
            },
            None => Choice::Navigate(Page::Outputs),
        };
        let low_battery = machine.battery.is_some_and(|b| b.percent <= 20 && !b.charging);
        let power_sub = match machine.battery {
            Some(b) if b.charging => format!("{}% · Charging", b.percent),
            Some(b) => format!("{}% · On battery", b.percent),
            None => "Power settings".to_owned(),
        };
        let mut body = div()
            .id("quick-home")
            .w_full()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .text_size(px(13.));
        body = body.child(
            div()
                .flex()
                .flex_none()
                .w_full()
                .gap(px(8.))
                .h(px(62.))
                .child(self.q_wide(
                    wifi_icon,
                    wifi_title,
                    self.radio_feedback(machine, Hit::Network).unwrap_or(wifi_sub),
                    wifi_on,
                    wifi_act,
                    Some(Page::Network),
                    t,
                    cx,
                ))
                .child(self.q_wide(
                    fi::BLUETOOTH,
                    "Bluetooth",
                    self.radio_feedback(machine, Hit::Bluetooth).unwrap_or(bt_sub),
                    bt_on,
                    bt_act,
                    Some(Page::Bluetooth),
                    t,
                    cx,
                )),
        );
        body = body
            .child(div().h(px(8.)).flex_none())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .w_full()
                    .gap(px(8.))
                    .h(px(62.))
                    .child(self.q_wide(
                        sound_glyph,
                        "Sound",
                        output.map_or("No output", |d| d.name.as_str()),
                        !muted && output.is_some(),
                        sound_act,
                        Some(Page::Outputs),
                        t,
                        cx,
                    ))
                    .child(self.q_wide(
                        if low_battery { fi::LEAF } else { fi::SPEED },
                        "Power",
                        &power_sub,
                        low_battery,
                        Choice::Navigate(Page::Power),
                        Some(Page::Power),
                        t,
                        cx,
                    )),
            )
            .child(div().h(px(12.)).flex_none());
        let brightness = machine
            .brightness
            .filter(|_| machine.brightness_generation != 0);
        if let Some(level) = brightness {
            body = body
                .child(
                    div()
                        .h(px(38.))
                        .flex_none()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .w(px(28.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(fluent_glyph(fi::SUN, 16., t.text)),
                        )
                        .child(self.q_track(level, Rail::Brightness, false, t, cx)),
                )
                .child(div().h(px(10.)).flex_none());
        }
        let volume = machine.audio.map_or(0, |a| a.percent);
        let expanded = self.quick_mixer;
        body = body
            .child(
                div()
                    .h(px(38.))
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .w(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(fluent_glyph(
                                volume_glyph(machine),
                                16.,
                                if muted { t.text_dim } else { t.text },
                            )),
                    )
                    .child(if can_adjust {
                        self.q_track(volume, Rail::Output, muted, t, cx)
                    } else {
                        div().flex_1().min_w_0().child(self.q_button(
                            "Sound settings", Choice::Windows(Hit::Sound), t, cx,
                        )).into_any_element()
                    })
                    .child(
                        div()
                            .id("quick-mixer-toggle")
                            .size(px(38.))
                            .flex_none()
                            .rounded(px(10.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.hover_strong))
                            .child(fluent_glyph(
                                if expanded { fi::UP } else { fi::DOWN },
                                15.,
                                t.text,
                            ))
                            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                                if super::granted(epoch) {
                                    this.quick_mixer = !this.quick_mixer;
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            })),
                    ),
            )
            .child(div().h(px(10.)).flex_none());
        if expanded {
            body = body
                .child(
                    div()
                        .h(px(28.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(px(4.))
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(t.text_dim)
                        .child("Volume mixer"),
                )
                .child(
                    div()
                        .id("quick-mixer-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(self.q_sessions(machine, t, cx)),
                );
        } else {
            let theme_label = if dark { "Dark" } else { "Light" };
            let smalls: [(char, &str, Option<bool>, QuickTap); 8] = [
                (
                    fi::BELL,
                    "Notifications",
                    None,
                    QuickTap::Choose(Choice::Windows(Hit::Clock)),
                ),
                (
                    fi::FOCUS,
                    "Focus",
                    None,
                    QuickTap::Choose(Choice::Quick(QuickAction::Focus)),
                ),
                (
                    fi::BRUSH,
                    theme_label,
                    Some(dark),
                    QuickTap::Request(super::quick::Request::Uri(
                        "ms-settings:personalization",
                    )),
                ),
                (
                    fi::PICTURE,
                    "Screenshot",
                    None,
                    QuickTap::Request(super::quick::Request::Uri("ms-screenclip:")),
                ),
                (
                    fi::PICKER,
                    "Colour picker",
                    None,
                    QuickTap::Request(super::quick::Request::ColourPicker),
                ),
                (
                    fi::NIGHT,
                    "Night light",
                    None,
                    QuickTap::Choose(Choice::Quick(QuickAction::NightLight)),
                ),
                (
                    fi::CAST,
                    "Cast",
                    None,
                    QuickTap::Choose(Choice::Quick(QuickAction::Cast)),
                ),
                (
                    fi::ACCESS,
                    "Accessibility",
                    None,
                    QuickTap::Request(super::quick::Request::Uri(
                        "ms-settings:easeofaccess",
                    )),
                ),
            ];
            for row in smalls.chunks(4) {
                let mut tiles = div().flex().gap(px(8.)).flex_none().w_full();
                for &(glyph, label, lit, ref tap) in row {
                    tiles = tiles.child(self.q_small(glyph, label, lit, tap.clone(), t, cx));
                }
                body = body.child(tiles).child(div().h(px(8.)).flex_none());
            }
        }
        body = body.child(div().h(px(4.)).flex_none());
        let mut footer_left = div().flex().items_center().gap(px(6.)).min_w_0().truncate();
        if let Some(b) = machine.battery {
            footer_left = footer_left
                .child(fluent_glyph(
                    battery_glyph(b),
                    18.,
                    if b.percent <= 10 && !b.charging { t.accent } else { t.text },
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(t.text_dim)
                        .child(format!(
                            "{}%{}",
                            b.percent,
                            if b.charging { " · Charging" } else { "" }
                        )),
                );
        } else if machine.privacy.microphone {
            footer_left = footer_left
                .child(fluent_glyph(fi::MIC, 14., t.accent))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(t.text_dim)
                        .child("Microphone in use"),
                );
        }
        let foot_btn = |id: &'static str, glyph: char, choice: Choice, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(36.))
                .flex_none()
                .rounded(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(t.hover_strong))
                .active(|s| s.bg(t.pressed))
                .child(fluent_glyph(glyph, 18., t.text))
                .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                    this.quick_choose(Some(choice), cx);
                    cx.stop_propagation();
                }))
                .into_any_element()
        };
        body.child(
            div()
                .h(px(36.))
                .flex_none()
                .w_full()
                .flex()
                .items_center()
                .child(footer_left)
                .child(div().flex_1())
                .child(foot_btn(
                    "quick-foot-calendar",
                    fi::CALENDAR,
                    Choice::Navigate(Page::Calendar),
                    cx,
                ))
                .child(foot_btn(
                    "quick-foot-menu",
                    fi::APPS,
                    Choice::Navigate(Page::Menu),
                    cx,
                ))
                .child(foot_btn("quick-foot-lock", fi::LOCK, Choice::Nex("lock"), cx))
                .child(foot_btn(
                    "quick-foot-settings",
                    fi::SETTINGS,
                    Choice::Quick(QuickAction::Settings),
                    cx,
                ))
                .child(foot_btn(
                    "quick-foot-power",
                    fi::POWER,
                    Choice::Navigate(Page::Power),
                    cx,
                )),
        )
        .into_any_element()
    }

    fn radio_feedback(&self, machine: &crate::status::Status, panel: Hit) -> Option<&'static str> {
        if self.pending_radio == Some(panel) {
            Some("Updating…")
        } else if menu_model::unique_radio(machine, panel).is_some_and(|r| machine.radio_change_failed(r)) {
            Some("Change failed")
        } else {
            None
        }
    }

    fn quick_network(&self, machine: &crate::status::Status, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let epoch = self.frame.epoch;
        let radio = menu_model::unique_radio(machine, Hit::Network);
        let toggle = radio.filter(|r| !machine.radio_change_failed(r)).map(|r| {
            (
                r.on,
                Choice::Radio { panel: Hit::Network, on: !r.on },
            )
        });
        let mut body = div()
            .id("quick-wifi-page")
            .w_full()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .child(self.q_header("Wi-Fi", toggle, t, cx))
            .when_some(self.radio_feedback(machine, Hit::Network), |s, note| {
                s.child(div().text_size(px(12.)).text_color(t.text_dim).child(note))
            })
            .child(div().h(px(12.)).flex_none());
        if radio.is_none_or(|r| !r.on) {
            body = body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(fluent_glyph(fi::WIFI[0], 28., t.text_dim))
                    .child(div().text_size(px(13.)).text_color(t.text_dim).child(if radio.is_some() {
                        "Wi-Fi is off"
                    } else {
                        "Manage Wi-Fi in Windows"
                    })),
            );
        } else if machine.wifi_networks.is_empty() {
            body = body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(fluent_glyph(fi::WIFI[4], 28., t.text_dim))
                    .child(div().text_size(px(13.)).text_color(t.text_dim).child("No networks reported")),
            );
        } else {
            let mut list = div()
                .id("quick-wifi-list")
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col();
            for n in &machine.wifi_networks {
                let observed = n.clone();
                let ssid = &n.ssid;
                let connected = n.connected;
                list = list.child(
                    div()
                        .id(SharedString::from(format!("quick-wifi-{ssid}")))
                        .flex_none()
                        .h(px(48.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .px(px(12.))
                        .rounded(px(12.))
                        .when(connected, |s| {
                            let mut c = t.accent;
                            c.a = 0.18;
                            s.bg(c)
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            if connected {
                                let mut c = t.accent;
                                c.a = 0.28;
                                s.bg(c)
                            } else {
                                s.bg(t.hover_strong)
                            }
                        })
                        .active(move |s| {
                            if connected {
                                let mut c = t.accent;
                                c.a = 0.38;
                                s.bg(c)
                            } else {
                                s.bg(t.pressed)
                            }
                        })
                        .child(fluent_glyph(
                            wifi_glyph(Some(n.signal)),
                            16.,
                            if connected { t.accent } else { t.text },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .when(connected, |s| s.font_weight(gpui::FontWeight::SEMIBOLD))
                                        .child(n.ssid.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_dim)
                                        .child(format!("{} · {}%", if connected {
                                            "Connected"
                                        } else if n.known {
                                            "Saved"
                                        } else if n.secure {
                                            "Secured"
                                        } else {
                                            "Open"
                                        }, n.signal)),
                                ),
                        )
                        .when(n.secure, |s| {
                            s.child(fluent_glyph(fi::LOCK, 11., t.text_dim))
                        })
                        .child(div().text_size(px(12.)).text_color(t.text).child(
                            if n.needs_windows() { "Windows…" } else if connected { "Disconnect" } else { "Connect" }
                        ))
                        .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                            if super::granted(epoch) {
                                if observed.needs_windows() {
                                    this.quick_choose(Some(Choice::Quick(QuickAction::AvailableNetworks)), cx);
                                } else {
                                    this.quick_tap(QuickTap::Request(super::quick::Request::Wifi(observed.clone())), cx);
                                }
                            }
                            cx.stop_propagation();
                        })),
                );
            }
            body = body.child(list);
        }
        body.child(div().h(px(10.)).flex_none())
            .child(self.q_button("Available networks in Windows", Choice::Quick(QuickAction::AvailableNetworks), t, cx))
            .child(div().h(px(6.)).flex_none())
            .child(self.q_button("Network settings", Choice::WifiSettings, t, cx))
            .into_any_element()
    }

    fn quick_bluetooth(&self, machine: &crate::status::Status, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let radio = menu_model::unique_radio(machine, Hit::Bluetooth);
        let toggle = radio.filter(|r| !machine.radio_change_failed(r)).map(|r| {
            (
                r.on,
                Choice::Radio { panel: Hit::Bluetooth, on: !r.on },
            )
        });
        let mut body = div()
            .id("quick-bluetooth-page")
            .w_full()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .child(self.q_header("Bluetooth", toggle, t, cx))
            .when_some(self.radio_feedback(machine, Hit::Bluetooth), |s, note| {
                s.child(div().text_size(px(12.)).text_color(t.text_dim).child(note))
            })
            .child(div().h(px(12.)).flex_none());
        if radio.is_none_or(|r| !r.on) {
            body = body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(fluent_glyph(fi::BLUETOOTH, 28., t.text_dim))
                    .child(div().text_size(px(13.)).text_color(t.text_dim).child(if radio.is_some() {
                        "Bluetooth is off"
                    } else {
                        "Manage Bluetooth in Windows"
                    })),
            );
        } else if machine.bluetooth_devices.is_empty() {
            body = body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(fluent_glyph(fi::BLUETOOTH, 28., t.text_dim))
                    .child(div().text_size(px(13.)).text_color(t.text_dim).child("No classic devices reported")),
            );
        } else {
            let mut list = div()
                .id("quick-bluetooth-list")
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col();
            for d in &machine.bluetooth_devices {
                list = list.child(
                    div()
                        .flex_none()
                        .w_full()
                        .h(px(48.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .px(px(12.))
                        .child(fluent_glyph(
                            fi::BLUETOOTH,
                            15.,
                            if d.connected { t.accent } else { t.text_dim },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(menu_model::shown(&d.name)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_dim)
                                        .child(match (d.connected, d.paired) {
                                            (true, _) => "Connected",
                                            (_, true) => "Paired",
                                            _ => "Remembered",
                                        }),
                                ),
                        ),
                );
            }
            body = body.child(list);
        }
        body.child(div().h(px(10.)).flex_none())
            .child(self.q_button("Devices", Choice::Windows(Hit::Bluetooth), t, cx))
            .into_any_element()
    }

    fn quick_sound(&self, machine: &crate::status::Status, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut fill = t.accent;
        fill.a = 0.22;
        let mut body = div()
            .id("quick-sound-page")
            .w_full()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .child(self.q_header("Sound", None, t, cx))
            .child(div().h(px(12.)).flex_none());
        let mut scroll = div()
            .id("quick-sound-scroll")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(4.))
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_dim)
                    .child("Play through"),
            );
        for (i, d) in machine.output_devices.iter().enumerate().take(24) {
            let choice = Choice::Device {
                flow: crate::audio_mixer::checked::Flow::Output,
                slot: i as u8,
            };
            scroll = scroll.child(
                div()
                    .id(SharedString::from(format!("quick-out-{i}")))
                    .flex_none()
                    .w_full()
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .rounded(px(12.))
                    .bg(if d.active { fill } else { t.hover })
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(if d.active {
                            let mut c = t.accent;
                            c.a = 0.34;
                            c
                        } else {
                            t.hover_strong
                        })
                    })
                    .active(move |s| {
                        s.bg(if d.active {
                            let mut c = t.accent;
                            c.a = 0.44;
                            c
                        } else {
                            t.pressed
                        })
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .when(d.active, |s| s.font_weight(gpui::FontWeight::SEMIBOLD))
                            .child(menu_model::shown(&d.name)),
                    )
                    .when(d.active, |s| {
                        s.child(fluent_glyph(fi::CHECK, 14., t.accent))
                    })
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.quick_choose(Some(choice), cx);
                        cx.stop_propagation();
                    })),
            );
        }
        if machine.output_devices.is_empty() {
            scroll = scroll.child(
                div()
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .px(px(14.))
                    .text_size(px(13.))
                    .text_color(t.text_dim)
                    .child("No playback devices available"),
            );
        }
        if let Some(mic) = machine.microphone
            && self.quick_binding.as_ref().is_some_and(|b| b.has_default(Flow::Input))
        {
            let input = machine.input_devices.iter().find(|d| d.active)
                .map(|d| menu_model::shown(&d.name)).unwrap_or_default();
            scroll = scroll
                .child(div().h(px(12.)).flex_none())
                .child(
                    div().w_full().h(px(34.)).flex_none().flex().items_center().gap(px(8.))
                        .child(fluent_glyph(fi::MIC, 15., if mic.muted { t.text_dim } else { t.text }))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(input))
                        .child(
                            div().id("quick-mic-mute").flex_none().cursor_pointer()
                                .px(px(12.)).py(px(6.)).rounded(px(9.)).bg(t.hover)
                                .hover(|s| s.bg(t.hover_strong)).active(|s| s.bg(t.pressed))
                                .text_size(px(12.)).child(if mic.muted { "Unmute mic" } else { "Mute mic" })
                                .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                                    this.quick_choose(Some(Choice::AudioMute {
                                        rail: Rail::Input, was: mic.muted,
                                    }), cx);
                                    cx.stop_propagation();
                                })),
                        ),
                )
                .child(
                    div().h(px(36.)).flex_none().w_full().px(px(8.)).flex().items_center().gap(px(12.))
                        .child(self.q_track(mic.percent, Rail::Input, mic.muted, t, cx))
                        .child(div().text_color(t.text_dim).text_size(px(12.)).child(format!("{}%", mic.percent))),
                );
        }
        scroll = scroll
            .child(div().h(px(12.)).flex_none())
            .child(
                div()
                    .h(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(4.))
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_dim)
                    .child("Apps"),
            )
            .child(div().h(px(4.)).flex_none())
            .child(self.q_sessions(machine, t, cx));
        body.child(scroll)
            .child(div().h(px(10.)).flex_none())
            .child(self.q_button("Sound settings", Choice::Windows(Hit::Sound), t, cx))
            .into_any_element()
    }

    fn quick_power(&self, machine: &crate::status::Status, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut fill = t.accent;
        fill.a = 0.22;
        let mut body = div()
            .id("quick-power-page")
            .w_full()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .text_size(px(13.))
            .child(self.q_header("Power", None, t, cx))
            .child(div().h(px(12.)).flex_none());
        if let Some(b) = machine.battery {
            let good = t.accent;
            body = body
                .child(
                    div()
                        .h(px(64.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .px(px(16.))
                        .rounded(px(16.))
                        .bg(t.hover)
                        .child(
                            div()
                                .size(px(38.))
                                .flex_none()
                                .rounded_full()
                                .border_4()
                                .border_color(if b.percent <= 15 && !b.charging {
                                    t.danger
                                } else {
                                    good
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("{}%", b.percent)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(17.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(format!("{}%", b.percent)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(t.text_dim)
                                        .child(if b.charging {
                                            "Charging"
                                        } else if b.percent <= 15 {
                                            "Low battery"
                                        } else {
                                            "On battery"
                                        }),
                                ),
                        ),
                )
                .child(div().h(px(12.)).flex_none());
        }
        let row = |this: &Self, label: &str, choice: Choice, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("quick-power-{label}")))
                .w_full()
                .h(px(42.))
                .flex_none()
                .flex()
                .items_center()
                .px(px(14.))
                .rounded(px(12.))
                .bg(t.hover)
                .cursor_pointer()
                .hover(|s| s.bg(t.hover_strong))
                .text_size(px(13.))
                .child(label.to_owned())
                .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                    this.quick_choose(Some(choice), cx);
                    cx.stop_propagation();
                }))
                .into_any_element()
        };
        body.child(
            div()
                .id("quick-power-rows")
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(row(self, "Display settings", Choice::Windows(Hit::Display), cx))
                .child(row(self, "Night light", Choice::Quick(QuickAction::NightLight), cx))
                .child(row(
                    self,
                    if self.quick_auto_hide {
                        "Dock auto-hide: On"
                    } else {
                        "Dock auto-hide: Off"
                    },
                    Choice::DockAutoHide(!self.quick_auto_hide),
                    cx,
                ))
                .child(row(self, "Power settings", Choice::Quick(QuickAction::Power), cx)),
        )
        .into_any_element()
    }

    fn quick_calendar(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        // Same month-grid design as the AppBar calendar menu
        // (`menu_calendar::month_grid`): month title, Today/prev/next controls,
        // 24px weekday row, 27px week rows, 26px round day cells with today in
        // the accent circle. The Date & time settings link stays below it.
        let cal = self.quick_calendar;
        let labels = calendar::labels(cal);
        let cells = cal.month.cells(labels.first, cal.today);
        let browsed = cal.month != cal.today.month;
        let can_prev = cal.month.navigate(-1) != cal.month;
        let can_next = cal.month.navigate(1) != cal.month;
        let nav = |id: &'static str, glyph: char, delta: i32, enabled: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .h(px(30.))
                .w(px(30.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(10.))
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .when(!enabled, |s| s.opacity(0.48))
                .when(enabled, |s| {
                    s.cursor_pointer()
                        .hover(|s| s.bg(t.hover_strong))
                        .active(|s| s.bg(t.pressed))
                        .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                            let today = calendar::today();
                            this.quick_calendar.refresh(today);
                            this.quick_calendar.change(delta);
                            cx.notify();
                            cx.stop_propagation();
                        }))
                })
                .child(fluent_glyph(glyph, 16., t.text))
                .into_any_element()
        };
        let mut controls = div().flex().items_center().flex_none().gap(px(2.));
        if browsed {
            controls = controls.child(
                div()
                    .id("calendar-today")
                    .h(px(30.))
                    .w(px(54.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover_strong))
                    .active(|s| s.bg(t.pressed))
                    .child("Today")
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                        let today = calendar::today();
                        this.quick_calendar.refresh(today);
                        this.quick_calendar.change(0);
                        cx.notify();
                        cx.stop_propagation();
                    })),
            );
        }
        controls = controls
            .child(nav("calendar-prev", fi::LEFT, -1, can_prev, cx))
            .child(nav("calendar-next", fi::RIGHT, 1, can_next, cx));
        let header = div()
            .flex()
            .items_center()
            .h(px(34.))
            .gap(px(4.))
            .child(
                div()
                    .pl(px(4.))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(labels.title.clone()),
            )
            .child(controls);
        let col = |i: usize| if labels.rtl { 6 - i } else { i };
        let cell = || div().flex().flex_1().min_w_0().items_center().justify_center();
        let mut weekdays = div()
            .px(px(4.))
            .flex()
            .items_center()
            .h(px(24.))
            .text_color(t.text_dim)
            .text_size(px(11.));
        for i in 0..7 {
            weekdays = weekdays
                .child(cell().child(div().truncate().child(labels.weekdays[col(i)].clone())));
        }
        let mut grid = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_none()
            .rounded(px(10.))
            .pb(px(6.))
            .child(header)
            .child(weekdays);
        for week in cells.chunks_exact(7) {
            let mut row = div().px(px(4.)).flex().items_center().h(px(27.));
            for i in 0..7 {
                let d = week[col(i)];
                row = row.child(
                    cell().child(
                        div()
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_size(px(13.))
                            .when(!d.current, |s| s.text_color(t.text_dim))
                            .when(d.today, |s| {
                                s.rounded_full()
                                    .bg(t.accent)
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(t.accent_fg)
                            })
                            .child(d.number.to_string()),
                    ),
                );
            }
            grid = grid.child(row);
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .id("quick-calendar-page")
            .w_full()
            .child(self.q_header("Calendar", None, t, cx))
            .child(div().h(px(12.)).flex_none())
            .child(grid)
            .child(div().h(px(12.)).flex_none())
            .child(self.q_button(
                "Date & time settings",
                Choice::DateTimeSettings,
                t,
                cx,
            ))
            .into_any_element()
    }

    fn quick_menu(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let entries = crate::overlay::tray::menu_entries(self.quick_game_mode);
        let mut list = div()
            .id("quick-nex-menu")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for entry in entries {
            let id = entry.id;
            let glyph = match id {
                "open" => fi::SEARCH,
                "all-apps" => fi::APPS,
                "settings" => fi::SETTINGS,
                "updates" => fi::DOWNLOAD,
                "game-mode" => fi::SCREEN,
                "lock" => fi::LOCK,
                "sleep" => fi::MOON,
                "shutdown" => fi::POWER,
                "restart" => fi::RESTART,
                "sign-out" => fi::SIGN_OUT,
                "quit" => fi::CLOSE,
                _ => fi::SETTINGS,
            };
            let choice = Choice::Nex(id);
            let separator = entry.separator_before;
            let label = entry.label.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("quick-nex-{id}")))
                    .w_full()
                    .h(px(42.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover_strong))
                    .active(|s| s.bg(t.pressed))
                    .when(separator, |s| s.border_t_1().border_color(t.divider))
                    .child(fluent_glyph(glyph, 16., t.text))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .child(label),
                    )
                    .when(entry.checked, |s| {
                        s.child(fluent_glyph(fi::CHECK, 14., t.accent))
                    })
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.quick_choose(Some(choice), cx);
                        cx.stop_propagation();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .text_color(t.text)
            .id("quick-menu-page")
            .w_full()
            .child(self.q_header("Nex", None, t, cx))
            .child(div().h(px(12.)).flex_none())
            .child(list)
            .into_any_element()
    }

    fn quick_rows(&self, panel: &Panel, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let epoch = self.frame.epoch;
        let mut rows = div()
            .id("native-dock-quick-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(6.))
            .py(px(6.));
        for (index, row) in panel.rows.iter().enumerate() {
            if row.heading {
                rows = rows.child(
                    div()
                        .flex_none()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .px(px(8.))
                        .text_size(px(11.))
                        .text_color(t.text_dim)
                        .when(row.separator, |s| s.border_t_1().border_color(t.divider))
                        .child(row.label.clone()),
                );
                continue;
            }
            if let (Some(level), Some(Choice::Level(rail))) = (row.level, row.choice) {
                rows = rows.child(self.quick_slider(index, &row.label, level, rail, t, cx));
                continue;
            }
            let back = index == 0
                && self.quick_page != Page::Home
                && matches!(row.choice, Some(Choice::Navigate(Page::Home)));
            let label = if back {
                format!("‹ {}", row.label)
            } else {
                row.label.clone()
            };
            let choice = row.choice;
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("quick:{}:{index}", panel.title)))
                    .flex_none()
                    .w_full()
                    .h(px(model::ROW))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .rounded(px(7.))
                    .text_size(px(12.))
                    .when(row.separator, |s| s.border_t_1().border_color(t.divider))
                    .when(choice.is_some(), |s| {
                        s.cursor_pointer()
                            .hover(|s| s.bg(t.hover_strong))
                            .active(|s| s.bg(t.pressed))
                    })
                    .child(
                        div()
                            .w(px(4.))
                            .h(px(4.))
                            .flex_none()
                            .rounded_full()
                            .when(row.checked, |s| s.bg(t.accent)),
                    )
                    .child(div().min_w_0().flex_1().truncate().child(label))
                    .when(!row.detail.is_empty(), |s| {
                        s.child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(t.text_dim)
                                .child(row.detail.clone()),
                        )
                    })
                    .when_some(row.meta.clone(), |s, meta| {
                        s.child(div().flex_none().text_size(px(11.)).text_color(t.text_dim).child(meta))
                    })
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        if super::granted(epoch) {
                            this.quick_choose(choice, cx);
                        }
                        cx.stop_propagation();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .text_size(px(12.))
            .child(
                div()
                    .h(px(model::HEADER))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(panel.title),
                    )
                    .when(!panel.badge.is_empty(), |header| {
                        header.child(
                            div().flex_none().text_size(px(11.)).text_color(t.text_dim).child(panel.badge),
                        )
                    }),
            )
            .child(rows)
            .into_any_element()
    }

    /// The pill mirrors Smooth's status island chunk: network glyph,
    /// volume glyph, battery glyph + percent, and a microphone indicator
    /// only while the microphone is actually in use.
    /// The pill's glyph row (Smooth's status chunk). The morphing surface
    /// in `render` owns the pill's box, fill and click; this is only its
    /// content, crossfaded out as the surface grows into the panel.
    fn pill_glyphs(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let machine = self.quick_machine.as_ref();
        let online = machine.is_some_and(|m| m.network);
        let net_glyph = machine.map_or(fi::OFFLINE, network_glyph);
        let vol_glyph = machine.map_or(fi::MUTE, volume_glyph);
        let muted = machine.is_some_and(|m| m.audio.is_some_and(|a| a.muted));
        let mic = machine.is_some_and(|m| m.privacy.microphone);
        let camera = machine.is_some_and(|m| m.privacy.camera);
        let settings = div()
            .id("quick-pill-settings")
            .relative()
            .w(px(68.))
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .rounded(px(12.))
            .cursor_pointer()
            .hover(|s| s.bg(t.hover_strong))
            .active(|s| s.bg(t.pressed))
            .when(mic || camera, |s| {
                s.child(
                    div()
                        .absolute()
                        .top(px(5.))
                        .right(px(5.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(t.accent),
                )
            })
            .child(fluent_glyph(
                net_glyph,
                22.,
                if online { t.text } else { t.text_dim },
            ))
            .child(fluent_glyph(
                vol_glyph,
                22.,
                if muted { t.text_dim } else { t.text },
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if super::granted(this.frame.epoch) {
                        this.toggle_quick(cx);
                    }
                    cx.stop_propagation();
                }),
            );
        let clock = div()
            .id("quick-pill-clock")
            .flex_1()
            .min_w_0()
            .h(px(44.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .rounded(px(12.))
            .cursor_pointer()
            .hover(|s| s.bg(t.hover_strong))
            .active(|s| s.bg(t.pressed))
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_center()
                    .text_size(px(10.5))
                    .text_color(t.text_dim)
                    .child(self.quick_clock.date.clone()),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_center()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.quick_clock.time.clone()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if super::granted(this.frame.epoch) {
                        if this.quick_open {
                            this.quick_choose(Some(Choice::Navigate(Page::Calendar)), cx);
                        } else {
                            this.open_quick_page(Page::Calendar, cx);
                        }
                    }
                    cx.stop_propagation();
                }),
            );
        div()
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .px(px(5.))
            .child(settings)
            .child(div().w(px(1.)).h(px(24.)).flex_none().mx(px(2.)).bg(t.divider))
            .child(clock)
            .into_any_element()
    }

    fn button(
        &self,
        node: Stateful<Div>,
        button: MouseButton,
        control: Control,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let epoch = self.frame.epoch;
        let code = if button == MouseButton::Middle { 1 } else { 0 };
        let node = node.active(|style| style.opacity(0.82));
        node.on_mouse_down(
            button,
            cx.listener(move |this, _, _, cx| {
                if super::granted(epoch) {
                    this.label = None;
                    this.hover_open = None;
                    this.press.start(epoch, code, control);
                }
                cx.stop_propagation();
            }),
        )
        .on_mouse_up(
            button,
            cx.listener(move |this, _, _, cx| {
                if this.press.finish(epoch, code, &control) && super::granted(epoch) {
                    let event = match control {
                        Control::Library => Event::Library(epoch),
                        Control::Group(t) => Event::Action(
                            epoch,
                            t,
                            if code == 1 {
                                DockAction::Minimize
                            } else {
                                DockAction::Activate
                            },
                        ),
                        Control::Open(t) => Event::Action(epoch, t, DockAction::Activate),
                        Control::Close(t) => Event::Action(epoch, t, DockAction::Close),
                    };
                    send(&this.proxy, event);
                    this.choose(None, cx);
                }
                cx.stop_propagation();
            }),
        )
        .on_mouse_up_out(
            button,
            cx.listener(move |this, _, _, _| {
                // Other controls also receive this notification. Cancel only the
                // exact press that started on this one, not the release next door.
                this.press.cancel_if(epoch, code, &control);
            }),
        )
    }
    fn is_active(&self, target: DockTarget) -> bool {
        model::is_foreground(
            self.frame.foreground,
            model::WindowOwner(target.hwnd, target.pid, target.thread),
        )
    }
    fn labeled(
        &self,
        button: Stateful<Div>,
        control: Control,
        title: String,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let bounds = std::rc::Rc::new(std::cell::Cell::new((0f32, 0f32)));
        let painted = bounds.clone();
        let epoch = self.frame.epoch;
        button.relative().child(gpui::canvas(
            |_, _, _| (),
            move |b, _, _, _| painted.set((f32::from(b.left()), f32::from(b.right()))),
        ).absolute().inset_0()).on_hover(cx.listener(move |dock, over: &bool, _, cx| {
            if !*over {
                if dock.label.as_ref().is_some_and(|(target, _)| *target == control) {
                    dock.label = None;
                }
                return;
            }
            if dock.menu_explicit || !super::granted(epoch) { return; }
            dock.choose(None, cx);
            let title = title.clone();
            let (left, right) = bounds.get();
            let raw = super::HWND_NATIVE.load(Ordering::Acquire);
            let task = cx.spawn(async move |this, cx| {
                use std::time::{Duration, Instant};
                cx.background_executor().timer(Duration::from_millis(420)).await;
                let current = || {
                    if !super::granted(epoch) || super::HWND_NATIVE.load(Ordering::Acquire) != raw {
                        return None;
                    }
                    super::label::anchor(raw, left, right)
                };
                let Some(anchor) = current() else { return; };
                let valid = this.update(cx, |dock, _| {
                    dock.frame.epoch == epoch && dock.menu.is_none() && dock.motion.is_none()
                }).unwrap_or(false);
                if !valid { return; }
                let Some(label) = super::label::Label::new(raw, anchor, &title, theme) else { return; };
                let animate = crate::overlay::platform::animations_enabled();
                let start = Instant::now();
                loop {
                    let t = if animate { (start.elapsed().as_secs_f32() / 0.12).min(1.) } else { 1. };
                    label.show(model::motion_ease(t));
                    if t >= 1. { break; }
                    cx.background_executor().timer(Duration::from_millis(16)).await;
                    if current() != Some(anchor) { return; }
                }
                // Win32 can miss a leave across the disjoint window region.
                loop {
                    cx.background_executor().timer(Duration::from_millis(60)).await;
                    if current() != Some(anchor) { return; }
                }
            });
            dock.label = Some((control, task));
        }))
    }

    fn library(&self, t: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let library = div()
            .id("native-dock-all-apps")
            .flex_none()
            .size(px(model::LIBRARY))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .bg(t.hover)
            .hover(|s| s.bg(t.hover_strong))
            .active(|s| s.bg(t.pressed))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children((0..2).map(|_| {
                        div().flex().gap(px(2.)).children(
                            (0..2).map(|_| div().size(px(6.)).rounded(px(1.5)).bg(t.text)),
                        )
                    })),
            );
        let library = self.labeled(library, Control::Library, "All apps".into(), t, cx);
        self.button(library, MouseButton::Left, Control::Library, cx)
    }
    fn slot(
        &self, g: &DockGroup, t: Theme, cx: &mut Context<Self>, dx: f32, alpha: f32,
    ) -> AnyElement {
        let Some(first) = g
            .windows
            .iter()
            .find(|win| self.is_active(win.target))
            .or_else(|| g.windows.first())
        else {
            return div().into_any_element();
        };
        let target = first.target;
        let active = self.is_active(target);
        let count = g.windows.len();
        let hover_path = g.path.clone();
        let right_path = g.path.clone();
        let mut slot = div()
            .id(SharedString::from(format!("dock:{}", g.path)))
            .relative()
            .flex_none()
            .size(px(model::BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(t.hover_strong))
            .active(|s| s.bg(t.pressed))
            .when(active, |s| s.bg(t.hover))
            .when(count > 1, |slot| slot.on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if !*over {
                    if this.hover_open.as_ref().is_some_and(|(path, _)| path == &hover_path) {
                        this.hover_open = None;
                    }
                } else if !this.menu_explicit {
                    this.label = None;
                    if this.menu.as_ref() == Some(&hover_path) {
                        this.choose(Some(hover_path.clone()), cx);
                        return;
                    }
                    // Crossing a group on the way to another icon should
                    // not resize the HWND and recreate both optical sheets.
                    let path = hover_path.clone();
                    let epoch = this.frame.epoch;
                    let task = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(140)).await;
                        let _ = this.update(cx, |dock, cx| {
                            let windows = dock.frame.snapshot.as_ref()
                                .and_then(|s| s.groups.iter().find(|g| g.path == path))
                                .map_or(0, |g| g.windows.len());
                            if super::granted(epoch) && model::hover_ready(
                                epoch, dock.frame.epoch, dock.menu_explicit,
                                dock.hover_open.as_ref().map(|(p, _)| p.as_str()), &path, windows,
                            ) {
                                dock.choose(Some(path), cx);
                            }
                        });
                    });
                    this.hover_open = Some((hover_path.clone(), task));
                }
            })))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    if super::granted(this.frame.epoch) {
                        if this.menu_explicit && this.menu.as_ref() == Some(&right_path)
                            && !this.picker_motion.is_some_and(|m| m.to == 0.)
                        {
                            this.choose(None, cx);
                        } else {
                            let already_open = this.menu.as_ref() == Some(&right_path);
                            this.menu_explicit = true;
                            this.pointer_watch = None;
                            if already_open && !this.picker_motion.is_some_and(|m| m.to == 0.) {
                                // Promote the hover window picker to the action
                                // menu in place, growing the sheet for its rows.
                                super::wake_if_open();
                                cx.notify();
                            } else {
                                this.choose(Some(right_path.clone()), cx);
                            }
                        }
                    }
                    cx.stop_propagation();
                }),
            );
        // A transition shifts the slot from its previous track offset to the
        // settled one without moving the flex layout around it.
        if dx != 0. {
            slot = slot.left(px(dx));
        }
        if alpha < 1. {
            slot = slot.opacity(alpha.clamp(0., 1.));
        }
        slot = self.button(slot, MouseButton::Left, Control::Group(target), cx);
        slot = self.button(slot, MouseButton::Middle, Control::Group(target), cx);
        if let Some(icon) = self.icons.get(&g.path) {
            slot = slot.child(
                img(icon.image_for(t.mode).image.clone()).size(px(model::ART)),
            );
        } else {
            slot = slot.child(
                div().text_size(px(13.)).child(
                    g.app
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                ),
            );
        }
        // Shape as well as color distinguishes focused from merely running.
        slot = slot.child(
            div()
                .absolute()
                .bottom(px(2.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(if active { 12. } else { 4. }))
                        .h(px(3.))
                        .rounded_full()
                        .bg(if active { t.text } else { t.text_dim }),
                ),
        );
        if count > 1 {
            slot = slot.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .right(px(0.))
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .rounded_full()
                    .bg(t.accent)
                    .text_color(t.accent_fg)
                    .text_size(px(9.))
                    .line_height(px(14.))
                    .text_center()
                    .child(if count > 99 {
                        "99+".into()
                    } else {
                        count.to_string()
                    }),
            );
        } else {
            let title = if g.app.trim().is_empty() { &first.title } else { &g.app };
            slot = self.labeled(slot, Control::Group(target), title.clone(), t, cx);
        }
        slot.into_any_element()
    }
    /// A group that just closed keeps its artwork for the length of the
    /// transition so it can fade out where it was instead of vanishing.
    fn leaving_slot(&self, leaving: &Leaving, eased: f32, mode: ThemeMode) -> AnyElement {
        let mut node = div()
            .absolute()
            .top(px(0.))
            .left(px(leaving.x))
            .size(px(model::BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .opacity((1. - eased).clamp(0., 1.));
        if let Some(icon) = &leaving.icon {
            node = node.child(
                img(icon.image_for(mode).image.clone()).size(px(model::ART)),
            );
        } else {
            node = node.child(
                div().text_size(px(13.)).child(
                    leaving
                        .group
                        .app
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                ),
            );
        }
        node.into_any_element()
    }
    fn chooser(&self, g: &DockGroup, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let single = g.windows.len() == 1;
        let mut rows = div()
            .id("native-dock-choices")
            .flex_1()
            .min_h(px(model::ROW))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for w in &g.windows {
            let target = w.target;
            let open = div()
                .id(SharedString::from(format!(
                    "open:{}:{}",
                    target.hwnd, target.generation
                )))
                .min_w_0()
                .flex_1()
                .truncate()
                .h_full()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover_strong))
                .active(|s| s.bg(t.pressed))
                .when(self.is_active(target), |s| s.bg(t.hover))
                .child(
                    div().size(px(4.)).flex_none().rounded_full()
                        .when(self.is_active(target), |dot| dot.bg(t.accent)),
                )
                .child(
                    div().min_w_0().flex_1().truncate()
                        .when(w.state.minimized, |s| s.text_color(t.text_dim))
                        .child(w.title.clone()),
                );
            let close = div()
                .id(SharedString::from(format!(
                    "close:{}:{}",
                    target.hwnd, target.generation
                )))
                .size(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.text_dim)
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover_strong).text_color(t.text))
                .active(|s| s.bg(t.pressed).text_color(t.text))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .line_height(px(16.))
                        .text_center()
                        .text_size(px(16.))
                        .child("×"),
                );
            rows = rows.child(
                div()
                    .group("dock-choice")
                    .flex()
                    .flex_none()
                    .w_full()
                    .h(px(model::ROW))
                    .line_height(px(model::ROW))
                    .items_center()
                    .gap(px(2.))
                    .child(self.button(open, MouseButton::Left, Control::Open(target), cx))
                    .when(!single || !self.menu_explicit, |row| {
                        row.child(
                            self.button(close, MouseButton::Left, Control::Close(target), cx)
                                .opacity(0.55)
                                .group_hover("dock-choice", |s| s.opacity(1.0)),
                        )
                    }),
            );
        }
        let mut commands = div().flex().flex_col().flex_none();
        if self.menu_explicit {
            let epoch = self.frame.epoch;
            for (index, (action, label)) in g.menu_actions(true).enumerate() {
                let targets: Vec<_> = g.windows.iter()
                    .filter(|w| w.state.allows(action))
                    .map(|w| w.target)
                    .collect();
                let mut row = div()
                    .id(label)
                    .flex_none()
                    .w_full()
                    .h(px(model::ROW))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .hover(|s| s.bg(t.hover_strong))
                    .active(|s| s.bg(t.pressed))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(label);
                if index == 0 {
                    row = row.border_t_1().border_color(t.divider);
                }
                commands = commands.child(row.on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                    if super::granted(epoch) {
                        for target in &targets {
                            send(&this.proxy, Event::Action(epoch, *target, action));
                        }
                    }
                    this.choose(None, cx);
                })));
            }
        }
        div()
            .id("native-dock-menu")
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(model::PICKER_PADDING / 2.))
            .text_size(px(12.))
            .child(
                div()
                    .h(px(model::HEADER))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .gap(px(8.))
                    .when_some(self.icons.get(&g.path), |header, icon| {
                        header.child(img(icon.image_for(t.mode).image.clone()).size(px(18.)).flex_none())
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(g.app.clone()),
                    )
                    .when(!single, |header| {
                        header.child(
                            div().flex_none().text_size(px(11.)).text_color(t.text_dim)
                                .child(g.windows.len().to_string()),
                        )
                    }),
            )
            .child(rows)
            .child(commands)
            .into_any_element()
    }
}
impl Client for Dock {
    const ROLE: &'static str = "Dock";

    fn surface(&mut self) -> &mut Surface {
        &mut self.surface
    }

    fn layout(&self, window: &Window, raw: isize) -> Layout {
        super::hwnd::acrylic_layout(window, raw)
    }

    fn style(&self) -> (PanelBackground, ThemeMode) {
        (self.acrylic_background, self.frame.mode.unwrap_or(ThemeMode::Dark))
    }
}

// Native Acrylic has one owner/commit. Optical Glass has separate ink
// for each sheet but shares one transparent lower tree and keeps the gap clear.
fn appearance(base: Theme, live: bool, optical_pending: bool) -> (Theme, gpui::Rgba) {
    if live {
        let mut theme = base.desktop_acrylic();
        theme.border = Theme::acrylic_edge();
        (theme, theme.panel_surface)
    } else if optical_pending {
        // Optical Glass is selected but its sheet has no verified frame yet.
        // Paint nothing rather than a scrim or guessed ink: the desktop stays
        // visible until the lens frame and its ink arrive together.
        let theme = base.pending_glass();
        (theme, theme.panel_surface)
    } else {
        (base, solid_surface(base))
    }
}

fn solid_surface(theme: Theme) -> gpui::Rgba {
    gpui::Rgba { a: 1., ..theme.bg_raised }
}

fn optical_appearance(fallback: (Theme, gpui::Rgba), face: &Face) -> (Theme, gpui::Rgba) {
    if let Some(ink) = face.live {
        let theme = Theme::for_mode(ink.mode()).optical_glass();
        (theme, theme.panel_surface)
    } else {
        fallback
    }
}

fn acrylic_background(panel: PanelBackground, wants_lens: bool, worker_holds_slot: bool) -> PanelBackground {
    // Glass can fall back to capture-free native frost without any optical
    // permission. Do not race an optical owner still releasing the same
    // lower tree, and never force Acrylic on an explicitly solid material.
    match (panel, wants_lens, worker_holds_slot) {
        (PanelBackground::Acrylic, _, true) => PanelBackground::Black,
        (PanelBackground::Glass, false, false) => PanelBackground::Acrylic,
        _ => panel,
    }
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = Theme::for_mode(self.frame.mode.unwrap_or(ThemeMode::Dark));
        let epoch = self.frame.epoch;
        let raw = super::HWND_NATIVE.load(Ordering::Acquire);
        let now = std::time::Instant::now();
        let sampled = self.motion.as_ref().map(|m| m.width.sample(now));
        if let Some((_, _, true)) = sampled {
            self.finish_motion(cx);
            super::wake_if_open();
        }
        let animated = sampled.filter(|(_, _, done)| !*done).map(|(w, e, _)| (w, e));
        if animated.is_some() {
            window.request_animation_frame();
        }
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let width = (f32::from(viewport.width) * scale).round() as i32;
        let height = (f32::from(viewport.height) * scale).round() as i32;
        let snapshot = self.frame.snapshot.clone();
        let groups = snapshot
            .as_ref()
            .map_or(&[][..], |s| s.groups.as_slice());
        let strip_dip = animated.map_or_else(|| model::strip_width(groups.len()), |(w, _)| w);
        let strip_px = ((strip_dip * scale).round() as i32).min(width);
        // The clipped Acrylic sheet and optical plan follow the drawn strip.
        super::hwnd::set_drawn_strip(Some(strip_px));
        let mut picker_progress = 1.;
        if let Some(motion) = self.picker_motion {
            let (progress, done) = motion.sample(now);
            picker_progress = progress;
            if !done {
                window.request_animation_frame();
            } else if motion.to == 0. {
                self.clear_picker();
                super::wake_if_open();
            } else {
                self.picker_motion = None;
            }
        }
        let menu_h = super::hwnd::draw_menu(picker_progress, scale) as f32 / scale;
        let picker_slide = 4. * (1. - picker_progress);
        let background = self.frame.background.unwrap_or(PanelBackground::Black);
        let optical = background == PanelBackground::Glass && dock::explicitly_enabled();
        let plan = if optical {
            // The strip sheet is always a union now: the pill shares it
            // even while the panel is closed.
            super::hwnd::optical_plan(window, raw, epoch, true)
        } else {
            Err(Declined::CONSENT_OFF)
        };
        // A placement-only decline is a transient resize frame while the
        // window settles; the live glass keeps its retained frame.
        self.glass.select_result(plan);
        // A placement-only decline on the way back from hidden (the window is
        // not granted/visible yet) is a pending lens, never an Acrylic
        // fallback: requesting Acrylic there committed a clipped frost layer
        // and exterior shadow right as the Dock revealed.
        let placement_pending = matches!(&plan, Err(Declined(why)) if *why == Declined::PLACEMENT.0);
        let lens_pending = self.glass.wants_lens() || placement_pending;
        self.acrylic_background = acrylic_background(
            background, lens_pending, self.glass.busy(),
        );
        let had_layer = self.surface.has_layer() || self.surface.live();
        let acrylic_live = self.draw_acrylic(window, cx);
        let fallback = appearance(base, acrylic_live, optical && lens_pending);
        if !self.surface.has_layer() && !self.surface.live()
            && let Some(optical) = self.glass.startable()
        {
            if !had_layer {
                // Nothing to release: start the worker in this frame instead
                // of waiting a frame for the next draw.
                let changed = self.glass.start(optical);
                if changed {
                    cx.notify();
                }
            } else {
                let weak = cx.weak_entity();
                window.on_next_frame(move |window, cx| {
                    let _ = weak.update(cx, |dock, cx| {
                        if dock.surface.has_layer() || dock.surface.live() {
                            return;
                        }
                        let ready = super::hwnd::optical_plan(window, raw, epoch, dock.menu.is_some()) == Ok(optical);
                        let changed = if ready { dock.glass.start(optical) } else { dock.glass.decline(optical) };
                        if changed { cx.notify(); }
                    });
                });
                window.request_animation_frame();
            }
        }
        let faces = self.glass.faces();
        // One optical plane, with independently voted foreground colors.
        let [strip_face, picker_face, ..] = faces;
        let strip_hidden = optical && lens_pending && strip_face.live.is_none();
        let picker_hidden = optical && lens_pending && picker_face.live.is_none();
        let status = if background == PanelBackground::Glass && super::granted(epoch) {
            let actual = if strip_face.live.is_some() { "classic-unfolded" }
                else if acrylic_live { "clipped-acrylic" } else { "solid" };
            let reason = match plan {
                Err(Declined(why)) => why,
                Ok(_) if strip_face.live.is_some() => "display backdrop frame committed",
                Ok(_) if self.glass.wants_lens() => "waiting for verified optical frame",
                Ok(_) => "optical worker or presentation unavailable",
            };
            Some((actual, reason))
        } else {
            None
        };
        if self.material_status != status {
            self.material_status = status;
            if let Some((actual, reason)) = status {
                crate::logging::info(&format!("[gpui] Dock material=glass face={actual}; {reason}"));
            }
        }
        let (mut t, fill) = optical_appearance(fallback, &strip_face);
        let (mut picker_theme, picker_fill) = optical_appearance(fallback, &picker_face);
        let strip = self.ink_transitions[0].sample(&mut t, strip_face.live.is_some(), now);
        let picker = self.ink_transitions[1].sample(&mut picker_theme, picker_face.live.is_some(), now);
        if strip || picker {
            window.request_animation_frame();
        }
        // This callback is registered DURING draw. The next display tick can
        // acknowledge this scene only after the current draw/present turn.
        let key = (epoch, width, height);
        if !super::granted(epoch)
            && self.announced != Some(key)
            && model::may_ack(
                epoch,
                super::DESIRED.load(Ordering::Acquire),
                super::PLACED.load(Ordering::Acquire),
                self.frame.snapshot.is_some(),
                || super::hwnd::matches_view(raw, width, height),
            )
            && let Some(snapshot) = self.frame.snapshot.clone()
        {
            self.announced = Some(key);
            let proxy = self.proxy.clone();
            let foreground_revision = self.frame.foreground_revision;
            let style_revision = self.frame.style_revision;
            window.on_next_frame(move |_, _| {
                if super::owns(epoch) {
                    send(
                        &proxy,
                        Event::Painted(super::FrameReceipt {
                            epoch,
                            viewport: (width, height),
                            snapshot,
                            foreground_revision,
                            style_revision,
                        }),
                    );
                }
            });
            window.request_animation_frame();
        }
        let menu_open = self.menu.is_some() && menu_h > 0.;
        let view_w = f32::from(viewport.width);
        let view_h = f32::from(viewport.height);
        let shown_strip = strip_dip.min(view_w).max(0.);
        let chooser_width = if self.cycle.is_some() {
            super::thumbnail::WIDTH
        } else {
            model::menu_width()
        };
        let shown_menu = chooser_width.min(view_w).max(0.);

        let mut root = div()
            .id("native-dock")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .font_family(LauncherType::family())
            .text_color(t.text)
            .opacity(
                if !super::granted(epoch) || (strip_hidden && (self.menu.is_none() || picker_hidden)) {
                    0.
                } else {
                    1.
                },
            );
        if menu_open {
            let border = t.border;
            root = root.child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if let Some(path) = dock_surface_path(
                            view_w, view_h, shown_strip, shown_menu, menu_h,
                            model::RADIUS, Some((fill, border)),
                        ) {
                            window.paint_path(path.0, fill);
                            if let Some(stroke) = path.1 {
                                window.paint_path(stroke, border);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        if menu_open && let Some(g) = groups.iter().find(|g| Some(&g.path) == self.menu.as_ref()) {
            let chooser = if let Some(cycle) = &self.cycle {
                let title = g.windows.iter().find(|w| w.target == cycle.selected())
                    .map_or_else(|| g.app.clone(), |w| w.title.clone());
                self.thumbnail.render(title, cycle.position(), picker_theme, picker_hidden, picker_progress)
            } else {
                self.chooser(g, picker_theme, cx)
            };
            let chooser = div()
                .flex()
                .flex_col()
                .min_h_0()
                .flex_1()
                .relative()
                .top(px(picker_slide))
                .opacity(picker_progress)
                .child(chooser)
                .into_any_element();
            let menu_left = ((view_w - shown_menu) * 0.5).max(0.);
            root = root.child(
                div()
                    .w(px(shown_menu))
                    .ml(px(menu_left))
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_none()
                    .h(px(menu_h))
                    .overflow_hidden()
                    .text_color(picker_theme.text)
                    .opacity(if picker_hidden { 0. } else { 1. })
                    .child(chooser),
            );
        }
        let eased = animated.map(|(_, e)| e);
        let slip = |path: &str, index: usize| -> (f32, f32) {
            match (&self.motion, eased) {
                (Some(motion), Some(eased)) => {
                    let to = model::slot_offset(index);
                    let from = motion.from_x.get(path).copied();
                    let dx = from.map_or(0., |from| model::slot_slide(from, to, eased));
                    let alpha = if from.is_some() { 1. } else { eased };
                    (dx, alpha)
                }
                _ => (0., 1.),
            }
        };
        let leaving = self.motion.as_ref().map_or_else(Vec::new, |motion| {
            motion
                .leaving
                .iter()
                .map(|leaving| self.leaving_slot(leaving, eased.unwrap_or(1.), t.mode))
                .collect::<Vec<_>>()
        });
        let items = div()
            .id("native-dock-icons")
            .relative()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap(px(model::GAP))
            .children(
                groups
                    .iter()
                    .enumerate()
                    .map(|(index, g)| {
                        let (dx, alpha) = slip(&g.path, index);
                        self.slot(g, t, cx, dx, alpha)
                    })
                    .collect::<Vec<_>>(),
            )
            .children(leaving);
        // Mirror the physical HWND region; flex centering can land on
        // a different half pixel when the chooser widens the viewport.
        let strip_left = model::strip_offset_px(width, strip_px);
        // The strip surrenders its own fill only to a live material sheet
        // (Acrylic layer committed, or the Glass strip face live) or to the
        // menu canvas below. The quick panel is a disjoint island, so on
        // solid themes — where no sheet paints the strip — suppressing the
        // fill left the strip transparent whenever the panel was open.
        let quick_on_sheet = self.quick_open && (acrylic_live || strip_face.live.is_some());
        let strip = div()
            .id("native-dock-strip")
            .flex_none()
            .w(px(strip_px as f32 / scale))
            .ml(px(strip_left as f32 / scale))
            .flex()
            .items_center()
            .flex_none()
            .max_w_full()
            .h(px(model::STRIP))
            .px(px(model::PAD))
            .rounded(px(model::RADIUS))
            .border_1()
            .border_color(if menu_open || quick_on_sheet { gpui::rgba(0) } else { t.border })
            .when(!menu_open && !quick_on_sheet, |strip| strip.bg(fill))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.choose(None, cx)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| this.choose(None, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.choose(None, cx)),
            )
            .child(self.library(t, cx))
            .child(
                div()
                    .flex_none()
                    .mx(px(model::SEPARATOR_GAP))
                    .w(px(1.))
                    .h(px(22.))
                    .bg(t.divider),
            )
            .when_else(
                groups.is_empty(),
                |s| {
                    s.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.text_dim)
                            .child("No running apps"),
                    )
                },
                |s| s.child(items),
            );
        root = root.child(div().w_full().flex().child(strip));
        // The pill surface itself morphs into the panel: its left and bottom
        // edges never move, it only grows upwards and rightwards from the
        // pill rect to the panel rect, with the pill glyphs crossfading into
        // panel content. The glass sheet behind it morphs identically
        // (`material_sheets`).
        let surface_t = if self.quick_open { picker_progress } else { 0. };
        let max_h = (view_h - 6.).max(model::ROW);
        let target_h = self.quick_target_height().min(max_h);
        let content_h = if let Some(motion) = self.quick_size {
            let (value, done) = motion.sample(now);
            if done {
                self.quick_size = None;
                target_h
            } else {
                // Keep the host placing the same intermediate height so the
                // glass sheet and hit region resize with the panel.
                window.request_animation_frame();
                super::wake_if_open();
                value.min(max_h)
            }
        } else {
            target_h
        };
        let strip_left = model::strip_offset_px(width, strip_px) as f32 / scale;
        let pill_left = strip_left + shown_strip + model::PILL_GAP;
        let panel_w = model::PANEL_W.min((view_w - pill_left).max(model::PILL_W));
        let surf_w = model::PILL_W + (panel_w - model::PILL_W) * surface_t;
        let surf_h = model::STRIP + (content_h - model::STRIP).max(0.) * surface_t;
        let mut surface = div()
            .id("native-dock-quick-pill")
            .absolute()
            .left(px(pill_left))
            .bottom(px(0.))
            .w(px(surf_w))
            .h(px(surf_h))
            .rounded(px(model::RADIUS))
            .bg(picker_fill)
            .border_1()
            .border_color(picker_theme.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_end();
        if self.quick_open {
            // Page crossfade progress, sampled on the same frame clock as
            // the height tween above so the outgoing page leaves as the
            // panel resizes instead of cutting over at the old height.
            let page_prog = match self.quick_page_tween {
                Some(motion) => {
                    let (value, done) = motion.sample(now);
                    if done {
                        self.quick_prev_page = None;
                        self.quick_page_tween = None;
                        1.
                    } else {
                        window.request_animation_frame();
                        value
                    }
                }
                None => 1.,
            };
            let prev_page = if page_prog < 1. {
                self.quick_prev_page
            } else {
                None
            };
            let body = self.quick_body(self.quick_page, picker_theme, cx);
            // Content enters only once the surface is mostly grown (and
            // leaves early on close), so rows are never seen squeezed or
            // clipped mid-morph; a small downward offset settles as the
            // fade completes.
            let fade = ((surface_t - 0.45) / 0.55).clamp(0., 1.);
            let in_fade = if prev_page.is_some() {
                ((page_prog - 0.35) / 0.65).clamp(0., 1.)
            } else {
                1.
            };
            surface = surface.child(
                div()
                    // Inner box excludes the 1px surface border on both edges.
                    .w_full()
                    .min_w_0()
                    .h(px((surf_h - model::PANEL_BORDER).max(0.)))
                    .flex_none()
                    .flex()
                    .relative()
                    .top(px((1. - fade) * 6. + (1. - in_fade) * 4.))
                    .opacity(if picker_hidden { 0. } else { fade * in_fade })
                    .child(body),
            );
            if let Some(prev_page) = prev_page {
                let out_fade = (1. - (page_prog / 0.65).clamp(0., 1.)) * fade;
                surface = surface.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .opacity(if picker_hidden { 0. } else { out_fade })
                        .child(self.quick_body(prev_page, picker_theme, cx)),
                );
            }
        }
        if surface_t < 1. {
            // Pill glyphs leave early in the morph (and return late on
            // close) so they never overlap the panel content mid-flight.
            let glyph_fade = 1. - ((surface_t - 0.1) / 0.4).clamp(0., 1.);
            surface = surface.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(glyph_fade)
                    .child(self.pill_glyphs(picker_theme, cx)),
            );
        }
        root.child(surface)
    }
}

/// Network glyph matching what Windows/Smooth shows for the active
/// connection: wired wins when both are connected, Wi-Fi shows its signal
/// level when associated, and the disconnected globe when no adapter is
/// connected.
fn wifi_glyph(signal: Option<u8>) -> char {
    let level = signal.map(|s| (s / 25) as usize).unwrap_or(4).clamp(1, 4);
    fi::WIFI[level]
}

fn network_glyph(machine: &crate::status::Status) -> char {
    if machine
        .networks
        .iter()
        .any(|n| n.kind == "ethernet" && n.connected)
    {
        return fi::ETHERNET;
    }
    if machine
        .networks
        .iter()
        .any(|n| n.kind == "wifi" && (n.connected || n.ssid.is_some()))
    {
        let signal = machine
            .wifi_networks
            .iter()
            .find(|n| n.connected)
            .map(|n| n.signal);
        return wifi_glyph(signal);
    }
    if machine.networks.iter().any(|n| n.connected) {
        return fi::ETHERNET;
    }
    fi::OFFLINE
}

fn volume_glyph(machine: &crate::status::Status) -> char {
    match machine.audio {
        Some(audio) if audio.muted => fi::MUTE,
        Some(audio) => match audio.percent {
            0 => fi::VOLUME[0],
            1..=33 => fi::VOLUME[1],
            34..=66 => fi::VOLUME[2],
            _ => fi::VOLUME[3],
        },
        None => fi::MUTE,
    }
}

fn battery_glyph(battery: crate::status::Battery) -> char {
    let level = ((usize::from(battery.percent) + 5) / 10).min(10);
    if battery.charging {
        fi::CHARGING[level]
    } else {
        fi::BATTERY[level]
    }
}

fn arc_quarter(
    b: &mut gpui::PathBuilder,
    from: (f32, f32),
    to: (f32, f32),
    center: (f32, f32),
    clockwise: bool,
) {
    let k = 0.5522848;
    let r = ((from.0 - center.0).powi(2) + (from.1 - center.1).powi(2)).sqrt();
    if r <= 0.001 {
        b.line_to(gpui::point(px(to.0), px(to.1)));
        return;
    }
    let sign = if clockwise { 1.0 } else { -1.0 };
    let tan = |(x, y): (f32, f32)| {
        (
            -(y - center.1) / r * sign,
            (x - center.0) / r * sign,
        )
    };
    let (tx0, ty0) = tan(from);
    let (tx1, ty1) = tan(to);
    let c1 = gpui::point(px(from.0 + tx0 * k * r), px(from.1 + ty0 * k * r));
    let c2 = gpui::point(px(to.0 - tx1 * k * r), px(to.1 - ty1 * k * r));
    b.cubic_bezier_to(gpui::point(px(to.0), px(to.1)), c1, c2);
}

fn dock_outline_path(
    width: f32,
    height: f32,
    strip_w: f32,
    menu_w: f32,
    menu_h: f32,
    radius: f32,
    stroke: Option<f32>,
) -> Option<gpui::Path<gpui::Pixels>> {
    if width <= 0. || height <= 0. || menu_h <= 0. {
        return None;
    }
    let top = (height - model::STRIP - menu_h).max(0.);
    let height = height - top;
    let r = radius.min(width * 0.5).min(height * 0.5);
    let m = menu_w.clamp(0., width);
    let s = strip_w.clamp(0., width);
    let mx = (width - m) * 0.5;
    let sx = (width - s) * 0.5;
    let radii = crate::overlay::dock_shape::union_radii(r, m, s);
    let menu_rb = radii.menu_bottom;
    let strip_rt = radii.strip_top;
    let f = radii.fillet;
    let mut b = match stroke {
        Some(w) => gpui::PathBuilder::stroke(px(w)),
        None => gpui::PathBuilder::fill(),
    };
    let pt = |x: f32, y: f32| gpui::point(px(x), px(top + y));
    let offset = |(x, y): (f32, f32)| (x, top + y);
    let arc = |b: &mut gpui::PathBuilder, from, to, center, clockwise| {
        arc_quarter(b, offset(from), offset(to), offset(center), clockwise);
    };
    if (s - m).abs() <= 0.01 {
        b.move_to(pt(r, 0.));
        b.line_to(pt(width - r, 0.));
        arc(&mut b, (width - r, 0.), (width, r), (width - r, r), true);
        b.line_to(pt(width, height - r));
        arc(&mut b, (width, height - r), (width - r, height), (width - r, height - r), true);
        b.line_to(pt(r, height));
        arc(&mut b, (r, height), (0., height - r), (r, height - r), true);
        b.line_to(pt(0., r));
        arc(&mut b, (0., r), (r, 0.), (r, r), true);
        b.close();
        return b.build().ok();
    }
    if s > m {
        // Top-hat: narrower menu, wider strip beneath. The strip's exposed
        // top corner radius and the concave fillet share the brim width.
        b.move_to(pt(mx + r, 0.));
        b.line_to(pt(mx + m - r, 0.));
        arc(&mut b, (mx + m - r, 0.), (mx + m, r), (mx + m - r, r), true);
        b.line_to(pt(mx + m, menu_h - f));
        if f > 0.05 {
            arc(
                &mut b,
                (mx + m, menu_h - f),
                (mx + m + f, menu_h),
                (mx + m + f, menu_h - f),
                false,
            );
        }
        b.line_to(pt(sx + s - strip_rt, menu_h));
        if strip_rt > 0.05 {
            arc(
                &mut b,
                (sx + s - strip_rt, menu_h),
                (sx + s, menu_h + strip_rt),
                (sx + s - strip_rt, menu_h + strip_rt),
                true,
            );
        }
        b.line_to(pt(sx + s, height - r));
        arc(&mut b, (sx + s, height - r), (sx + s - r, height), (sx + s - r, height - r), true);
        b.line_to(pt(sx + r, height));
        arc(&mut b, (sx + r, height), (sx, height - r), (sx + r, height - r), true);
        b.line_to(pt(sx, menu_h + strip_rt));
        if strip_rt > 0.05 {
            arc(
                &mut b,
                (sx, menu_h + strip_rt),
                (sx + strip_rt, menu_h),
                (sx + strip_rt, menu_h + strip_rt),
                true,
            );
        }
        b.line_to(pt(mx - f, menu_h));
        if f > 0.05 {
            arc(
                &mut b,
                (mx - f, menu_h),
                (mx, menu_h - f),
                (mx - f, menu_h - f),
                false,
            );
        }
        b.line_to(pt(mx, r));
        arc(&mut b, (mx, r), (mx + r, 0.), (mx + r, r), true);
        b.close();
    } else {
        // Wider menu overhanging a narrower strip. The menu bottom corner
        // and the concave join sit inside the overhang, never forming a horn.
        b.move_to(pt(mx + r, 0.));
        b.line_to(pt(mx + m - r, 0.));
        arc(&mut b, (mx + m - r, 0.), (mx + m, r), (mx + m - r, r), true);
        b.line_to(pt(mx + m, menu_h - menu_rb));
        if menu_rb > 0.05 {
            arc(
                &mut b,
                (mx + m, menu_h - menu_rb),
                (mx + m - menu_rb, menu_h),
                (mx + m - menu_rb, menu_h - menu_rb),
                true,
            );
        }
        b.line_to(pt(sx + s + f, menu_h));
        if f > 0.05 {
            arc(
                &mut b,
                (sx + s + f, menu_h),
                (sx + s, menu_h + f),
                (sx + s + f, menu_h + f),
                false,
            );
        }
        b.line_to(pt(sx + s, height - r));
        arc(&mut b, (sx + s, height - r), (sx + s - r, height), (sx + s - r, height - r), true);
        b.line_to(pt(sx + r, height));
        arc(&mut b, (sx + r, height), (sx, height - r), (sx + r, height - r), true);
        b.line_to(pt(sx, menu_h + f));
        if f > 0.05 {
            arc(
                &mut b,
                (sx, menu_h + f),
                (sx - f, menu_h),
                (sx - f, menu_h + f),
                false,
            );
        }
        b.line_to(pt(mx + menu_rb, menu_h));
        if menu_rb > 0.05 {
            arc(
                &mut b,
                (mx + menu_rb, menu_h),
                (mx, menu_h - menu_rb),
                (mx + menu_rb, menu_h - menu_rb),
                true,
            );
        }
        b.line_to(pt(mx, r));
        arc(&mut b, (mx, r), (mx + r, 0.), (mx + r, r), true);
        b.close();
    }
    b.build().ok()
}

fn dock_surface_path(
    width: f32,
    height: f32,
    strip_w: f32,
    menu_w: f32,
    menu_h: f32,
    radius: f32,
    _colors: Option<(gpui::Rgba, gpui::Rgba)>,
) -> Option<(gpui::Path<gpui::Pixels>, Option<gpui::Path<gpui::Pixels>>)> {
    let fill = dock_outline_path(width, height, strip_w, menu_w, menu_h, radius, None)?;
    let stroke = dock_outline_path(width, height, strip_w, menu_w, menu_h, radius, Some(1.))?;
    Some((fill, Some(stroke)))
}

#[cfg(test)]
mod gpui_dock_surface_tests {
    use super::*;

    #[test]
    fn optical_preview_fallback_never_competes_for_the_lower_tree() {
        use PanelBackground::{Acrylic, Black, Glass, White};
        for panel in [Acrylic, Black, White] {
            assert_eq!(acrylic_background(panel, false, false), panel);
        }
        let without_optics = dock::new_glass();
        assert_eq!(acrylic_background(Glass, without_optics.wants_lens(), without_optics.busy()), Acrylic);
        assert_eq!(acrylic_background(Glass, false, true), Glass);
        assert_eq!(acrylic_background(Glass, true, false), Glass);
        assert_eq!(acrylic_background(Acrylic, false, true), Black);
    }

    #[test]
    fn strip_and_chooser_use_only_the_verified_backdrop_or_opaque_fallback() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut theme = Theme::for_mode(mode);
            let expected = theme.bg_raised;
            theme.bg_raised.a = 0.;
            let (solid, opaque) = appearance(theme, false, false);
            assert_eq!(opaque, expected);
            assert_eq!(opaque.a, 1.);
            let (glass, tint) = appearance(theme, false, true);
            // Pending paints nothing until the verified lens frame is live.
            assert_eq!(tint.a, 0.);
            assert_eq!(glass.panel_surface.a, 0.);
            assert_eq!(glass.text.a, 0.);
            assert_eq!(glass.accent.a, 0.);
            let luminance = |c: gpui::Rgba| {
                let linear = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
                0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
            };
            let background = luminance(opaque);
            for text in [solid.text, solid.text_dim] {
                let foreground = luminance(text);
                assert!((background.max(foreground) + 0.05) / (background.min(foreground) + 0.05) >= 4.5);
            }
            let (live, fill) = appearance(theme, true, true);
            assert_eq!(fill, live.panel_surface);
            assert_eq!(fill.a, 0.);
        }
    }

    #[test]
    fn pill_network_glyph_follows_windows_connection_precedence() {
        use crate::status::{Audio, NetworkAdapter, Status};
        let adapter = |kind: &'static str, ssid: Option<&str>, connected: bool| NetworkAdapter {
            name: kind.into(),
            kind,
            ssid: ssid.map(str::to_owned),
            connected,
            link_up: connected,
        };
        let mut status = Status::default();
        assert_eq!(network_glyph(&status), fi::OFFLINE);
        status.networks = vec![adapter("wifi", Some("Home"), true)];
        assert_eq!(network_glyph(&status), fi::WIFI[4]);
        // Both connected: Windows shows the wired connection, glyph E839.
        status.networks.push(adapter("ethernet", None, true));
        assert_eq!(network_glyph(&status), '\u{E839}');
        status.networks = vec![adapter("ethernet", None, false)];
        assert_eq!(network_glyph(&status), fi::OFFLINE);
        status.audio = Some(Audio { percent: 50, muted: false });
        assert_eq!(volume_glyph(&status), fi::VOLUME[2]);
        status.audio = Some(Audio { percent: 0, muted: false });
        assert_eq!(volume_glyph(&status), fi::VOLUME[0]);
        status.audio = Some(Audio { percent: 50, muted: true });
        assert_eq!(volume_glyph(&status), fi::MUTE);
        assert_eq!(wifi_glyph(Some(20)), fi::WIFI[1]);
        assert_eq!(wifi_glyph(Some(55)), fi::WIFI[2]);
        assert_eq!(wifi_glyph(Some(80)), fi::WIFI[3]);
        assert_eq!(wifi_glyph(Some(100)), fi::WIFI[4]);
    }

    #[test]
    fn sound_device_selection_waits_for_the_worker_readback() {
        use crate::audio_mixer::{AudioDevice, checked::Action};
        use crate::status::Status;
        use super::super::quick::{Binding, Request, request_for};

        let mut status = Status::default();
        status.output_devices = vec![
            AudioDevice { id: "a".into(), name: "Speakers".into(), active: true },
            AudioDevice { id: "b".into(), name: "Headphones".into(), active: false },
        ];
        let observed = Binding::new(&status);
        let select = Choice::Device { flow: Flow::Output, slot: 1 };
        assert!(matches!(request_for(select, &status, &observed),
            Some(Request::Audio(Action::Select { previous, requested, .. }))
                if previous == "a" && requested == "b"));
        status.output_devices[0].active = false;
        status.output_devices[1].active = true;
        assert!(request_for(select, &status, &observed).is_none());
    }
}
