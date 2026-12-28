mod find;
mod background;
use background::Command as Background;

use super::model::{Choice, Draft, Field, Page};
use super::studio;
use super::surface;
use crate::overlay::gpui_acrylic::{Client, Request, Surface};
use super::watch;
use crate::overlay::host::gpui_recording::Lease;
use raw_window_handle::HasWindowHandle;
use super::{Feedback, OverlayEvent, Sender, SystemTheme};
use crate::overlay::gpui_chrome::glyph;
use crate::overlay::gpui_theme::{LauncherType, Theme, ThemeMode};
use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, FocusHandle, FontWeight, KeyDownEvent, Render, Window,
    PathPromptOptions, ScrollHandle, StatefulInteractiveElement, Task, div, prelude::*, px, rgb, rgba,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Page(Page),
    Find,
    Step(Field, bool),
    Choose(Choice),
    Record,
    Wallpaper(Background),
    Browse,
    Paste,
    Remove(usize),
    Revert,
    Save,
    Stay,
    Discard,
}

impl Page {
    fn icon(self) -> &'static str {
        match self {
            Self::Desktop => "controls-home.svg",
            Self::Appearance => "controls-sun.svg",
            Self::Launcher => "show-apps.svg",
            Self::Search => "search.svg",
            Self::Folders => "command-folder.svg",
        }
    }
}

/// Keep the visual rows and the keyboard's scroll targets in one order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyRow {
    Section(&'static str),
    Field(Field),
    Shortcut,
    Wallpaper,
    FolderTools,
    Folder(usize),
}

impl BodyRow {
    fn owns(self, action: Action) -> bool {
        match (self, action) {
            (Self::Field(field), Action::Step(target, _)) => target == field,
            (Self::Field(field), Action::Choose(choice)) => choice.field() == field,
            (Self::Shortcut, Action::Record) => true,
            (Self::Wallpaper, Action::Wallpaper(_)) => true,
            (Self::FolderTools, Action::Browse | Action::Paste) => true,
            (Self::Folder(id), Action::Remove(target)) => target == id,
            _ => false,
        }
    }
}

fn dashboard_rows(page: Page, folders: impl IntoIterator<Item = usize>) -> Vec<BodyRow> {
    use BodyRow::{Section, Shortcut};
    use Field::*;
    let mut rows = Vec::new();
    let mut section = None;
    for &field in page.fields() {
        // Each page's first group already has a persistent title.
        let label = match field {
            Bar | Dock | AutoHide | Material | Layout | Grid | Mode | Files | Folders | Results => None,
            DockGlass | LauncherGlass | AppBarGlass | AppBarDisplay => Some("Live refraction"),
            Startup => Some("Startup & shortcut"),
            Fill | Pins => Some("Quick Launch"),
            Dsl | Provider => Some("Search behavior"),
        };
        if section != label {
            if let Some(title) = label { rows.push(Section(title)); }
            section = label;
        }
        rows.push(BodyRow::Field(field));
    }
    if page == Page::Desktop {
        rows.push(Shortcut);
        rows.extend([Section("Wallpaper"), BodyRow::Wallpaper]);
    }
    if page == Page::Folders {
        rows.push(BodyRow::FolderTools);
        rows.extend(folders.into_iter().map(BodyRow::Folder));
    }
    rows
}

fn field_hint(field: Field) -> Option<&'static str> {
    match field {
        Field::Bar => Some("Keep menus and system controls at the top of the screen."),
        Field::AutoHide => Some("Move the pointer to the screen edge to reveal it."),
        Field::LauncherGlass if crate::overlay::refraction::launcher::preview_override() =>
            Some("Display capture is also enabled by NEX_GPUI_LAUNCHER_MATERIALS. Remove it and restart to use this switch alone."),
        Field::AppBarGlass if crate::overlay::refraction::popover::preview_override() =>
            Some("Window capture is also enabled by NEX_GPUI_APPBAR_POPOVER_GLASS. Remove it and restart to use this switch alone."),
        Field::LauncherGlass => Some("Samples the whole display while the Launcher or All Apps is open."),
        Field::DockGlass => Some("Samples the whole display while the Dock or its picker is visible."),
        Field::AppBarGlass => Some("Samples the entire previous app window only while a dropdown is open."),
        Field::AppBarDisplay => Some("Samples the whole display while a dropdown is open, including wallpaper. Overrides window capture."),
        Field::Fill => Some("Fill empty slots after pinned apps."),
        Field::Dsl => Some("Use operators and prefixes to narrow a query."),
        _ => None,
    }
}

/// Raw input and the focused GPUI window run on separate threads. Whichever
/// receives a shortcut first, the recording gesture itself must never save
/// the draft (Ctrl+S) or close the window (Escape).
#[derive(Default)]
struct CaptureEcho {
    saw_save: bool,
    saw_find: bool,
    pending: Option<&'static str>,
}

impl CaptureEcho {
    fn recorded(&mut self, combo: &str) {
        self.pending = match combo {
            "" => Some("escape"),
            "Ctrl+S" | "Ctrl+Shift+S" if !self.saw_save => Some("s"),
            "Ctrl+F" | "Ctrl+Shift+F" if !self.saw_find => Some("f"),
            _ => None,
        };
    }

    fn consume(&mut self, recording: bool, key: &str, ctrl: bool) -> bool {
        if recording {
            self.saw_save |= ctrl && key == "s";
            self.saw_find |= ctrl && key == "f";
            return true;
        }
        match self.pending.take() {
            Some("s") => ctrl && key == "s",
            Some("f") => ctrl && key == "f",
            Some("escape") => key == "escape",
            _ => false,
        }
    }
}

pub(super) struct Settings {
    draft: Draft,
    system: SystemTheme,
    surface: Surface,
    _policy_task: Task<()>,
    events: Sender<OverlayEvent>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    page: Page,
    finder: Option<find::Finder>,
    motion: bool,
    animated_toggle: Option<Action>,
    selected: Option<Action>,
    confirm_close: bool,
    close_after_save: bool,
    opened: bool,
    picking: bool,
    wallpaper: background::State,
    recording: Option<Lease>,
    gesture: u64,
    echo: CaptureEcho,
    index: Option<watch::State>,
    index_task: Option<Task<()>>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        self.recording = None;
        self.index_task = None;
        if self.opened {
            let _ = self.events.send(OverlayEvent::SettingsClosed);
        }
    }
}

impl Settings {
    pub fn new(
        draft: Draft,
        system: SystemTheme,
        events: Sender<OverlayEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.echo = CaptureEcho::default();
                if view.recording.take().is_some() { cx.notify(); }
            }
        }).detach();
        let editor = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            editor.update(cx, |view, cx| {
                view.end_find(window);
                view.may_close(cx)
            }).unwrap_or(true)
        });
        let changes = surface::changes();
        let policy_task = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |view, cx| {
                    view.system = crate::overlay::platform::detect_system_theme();
                    view.surface.invalidate();
                    cx.notify();
                }).is_err() { break; }
            }
        });
        let panel = draft.edit.panel_background;
        let mode = ThemeMode::for_panel(panel, system, None);
        let request = Request::new(super::hwnd(window), panel, mode);
        Self {
            draft, system, events, focus,
            surface: Surface::open(request, |r| r.apply(Self::ROLE)),
            _policy_task: policy_task,
            scroll: ScrollHandle::new(),
            page: Page::Desktop,
            finder: None,
            motion: false,
            animated_toggle: None,
            selected: None,
            confirm_close: false,
            close_after_save: false,
            opened: false,
            picking: false,
            wallpaper: background::State::new(),
            recording: None,
            gesture: 0,
            echo: CaptureEcho::default(),
            index: None,
            index_task: None,
        }
    }

    pub(super) fn picking_folder(&self) -> bool { self.picking }

    pub fn opened(&mut self) {
        self.opened = true;
    }

    pub fn receive(&mut self, feedback: Feedback, window: &mut Window, cx: &mut Context<Self>) {
        let ack = self.draft.saving && matches!(&feedback, Feedback::Saved(_));
        let index = ack && self.draft.roots_changed();
        self.draft.receive(feedback);
        if ack {
            if std::mem::take(&mut self.close_after_save) && self.draft.applied {
                window.remove_window();
                return;
            }
            if index && self.draft.applied {
                self.watch_index(cx);
            }
        }
        if !self.draft.dirty() { self.confirm_close = false; }
        cx.notify();
    }

    fn record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hwnd = match window.window_handle().ok().map(|h| h.as_raw()) {
            Some(raw_window_handle::RawWindowHandle::Win32(win)) => win.hwnd.get(),
            _ => 0,
        };
        let Some((lease, result)) = Lease::start(hwnd) else {
            self.draft.error = Some("Couldn't start shortcut recording. Focus Settings and try again.".into());
            return;
        };
        self.draft.error = None;
        self.selected = None;
        self.recording = Some(lease);
        self.echo = CaptureEcho::default();
        self.gesture = self.gesture.wrapping_add(1);
        let gesture = self.gesture;
        cx.spawn(async move |this, cx| {
            let combo = result.recv().await;
            let _ = this.update(cx, |view, cx| {
                if view.gesture == gesture && view.recording.take().is_some() {
                    if let Ok(combo) = combo {
                        view.echo.recorded(&combo);
                        view.draft.set_shortcut(&combo);
                    }
                    cx.notify();
                }
            });
        }).detach();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        self.picking = true;
        self.draft.error = None;
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = result.await;
            let _ = this.update(cx, |view, cx| {
                view.picking = false;
                match paths {
                    Ok(Ok(Some(paths))) => {
                        for path in paths {
                            if let Some(path) = path.to_str() {
                                view.draft.add_folder(path);
                            } else {
                                view.draft.error = Some("That path cannot be stored as text.".into());
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => view.draft.error = Some("Could not open the folder picker. Try Paste path.".into()),
                }
                cx.notify();
            });
        }).detach();
    }

    fn watch_index(&mut self, cx: &mut Context<Self>) {
        self.index = Some(watch::State::Waiting);
        // Replacing this Task cancels the previous sample loop. Never
        // overlap requests, block the owner loop, or poll a closed editor.
        self.index_task = Some(cx.spawn(async move |this, cx| {
            let start = std::time::Instant::now();
            let mut watch = watch::Watch::default();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                let status = cx.background_executor().spawn(async { watch::sample() }).await;
                let state = watch.observe(status, start.elapsed());
                if this.update(cx, |view, cx| {
                    if view.index != Some(state) {
                        view.index = Some(state);
                        cx.notify();
                    }
                }).is_err() || state.terminal() { break; }
            }
        }));
    }

    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.recording = None;
        if self.picking { return false; }
        if self.draft.saving { return false; }
        if !self.draft.dirty() { return true; }
        self.confirm_close = true;
        self.selected = Some(Action::Stay);
        cx.notify();
        false
    }

    fn enabled(&self, action: Action) -> bool {
        if self.picking { return false; }
        if self.recording.is_some() { return action == Action::Record; }
        if self.confirm_close { return matches!(action, Action::Stay | Action::Discard | Action::Save); }
        match action {
            Action::Page(_) | Action::Find => true,
            Action::Choose(choice) => self.page.fields().contains(&choice.field()) && self.draft.enabled(choice.field(), true),
            Action::Step(field, forward) => self.draft.enabled(field, forward),
            Action::Record | Action::Browse | Action::Paste => !self.draft.saving,
            Action::Wallpaper(command) => self.page == Page::Desktop && self.wallpaper.enabled(command),
            Action::Remove(id) => !self.draft.saving && self.draft.extra.folders.len() > 1
                && self.draft.extra.folders.iter().any(|folder| folder.id == id),
            Action::Revert => !self.draft.saving && self.draft.changed(),
            Action::Save => !self.draft.saving && self.draft.dirty(),
            Action::Stay | Action::Discard => false,
        }
    }

    fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled(action) { return; }
        if action != Action::Find { self.end_find(window); }
        self.animated_toggle = None;
        match action {
            Action::Find => {
                self.motion = false;
                self.begin_find(window, cx);
            }
            Action::Page(page) => {
                self.motion = self.selected.is_none() && self.page != page && crate::overlay::platform::animations_enabled();
                self.page = page;
                self.scroll = ScrollHandle::new();
            }
            Action::Step(field, forward) => {
                if field.is_toggle() && self.selected.is_none() && crate::overlay::platform::animations_enabled() {
                    self.animated_toggle = Some(action);
                }
                self.draft.change(field, forward);
            }
            Action::Choose(choice) => self.draft.select(choice),
            Action::Revert => self.draft.revert(),
            Action::Save => {
                if let Some(body) = self.draft.begin_save() {
                    self.close_after_save = std::mem::take(&mut self.confirm_close);
                    if self.events.send(OverlayEvent::SaveSettings(body)).is_err() {
                        self.close_after_save = false;
                        self.draft.receive(Feedback::Saved(Err("Nex is no longer running.".into())));
                    }
                }
            }
            Action::Stay => {
                self.selected = None;
                self.confirm_close = false;
            }
            Action::Discard => window.remove_window(),
            Action::Record => {
                if self.recording.take().is_none() { self.record(window, cx); }
            }
            Action::Browse => self.choose_folder(cx),
            Action::Wallpaper(command) => self.background_action(command, cx),
            Action::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.draft.add_folder(&text);
                } else {
                    self.draft.error = Some("Copy a folder path first.".into());
                }
            }
            Action::Remove(id) => {
                self.draft.remove_folder(id);
                self.selected = None;
            }
        }
        cx.notify();
    }

    fn body_rows(&self) -> Vec<BodyRow> {
        dashboard_rows(self.page, self.draft.extra.folders.iter().map(|folder| folder.id))
    }

    fn actions(&self) -> Vec<Action> {
        if self.confirm_close { return vec![Action::Stay, Action::Discard, Action::Save]; }
        let mut result = Page::ALL.map(Action::Page).to_vec();
        result.push(Action::Find);
        for row in self.body_rows() {
            match row {
                BodyRow::Section(_) => {}
                BodyRow::Field(field) => {
                    if let Some(choice) = Choice::current(field, self.draft.edit) {
                        // Segmented choices expose one tab stop, not one per segment.
                        result.push(Action::Choose(choice));
                    } else {
                        if !field.is_toggle() { result.push(Action::Step(field, false)); }
                        result.push(Action::Step(field, true));
                    }
                }
                BodyRow::Shortcut => result.push(Action::Record),
                BodyRow::Wallpaper => result.extend(Background::ALL.map(Action::Wallpaper)),
                BodyRow::FolderTools => result.extend([Action::Paste, Action::Browse]),
                BodyRow::Folder(id) => result.push(Action::Remove(id)),
            }
        }
        result.extend([Action::Revert, Action::Save]);
        result.retain(|a| self.enabled(*a));
        result
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.picking { return; }
        if self.echo.consume(self.recording.is_some(), key.key.as_str(), key.modifiers.control) {
            if key.key == "escape" {
                self.recording = None;
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key.modifiers.alt || key.modifiers.platform { return; }
        // While editing the local query, ordinary keys (including Ctrl+V on
        // Folders) belong to the text editor, never the hidden settings.
        if self.finder.is_some() && !(key.modifiers.control && matches!(
            key.key.as_str(), "f" | "s" | "1" | "2" | "3" | "4" | "5"
        )) {
            self.find_key(event, window, cx);
            return;
        }
        if key.modifiers.control {
            if event.is_held { return; }
            match key.key.as_str() {
                "1" | "2" | "3" | "4" | "5" => {
                    let page = Page::ALL[(key.key.as_bytes()[0] - b'1') as usize];
                    if self.enabled(Action::Page(page)) {
                        self.selected = Some(Action::Page(page));
                        self.run(Action::Page(page), window, cx);
                    }
                }
                "f" => self.run(Action::Find, window, cx),
                "s" => self.run(Action::Save, window, cx),
                "v" if self.page == Page::Folders => self.run(Action::Paste, window, cx),
                _ => return,
            }
        } else {
            match key.key.as_str() {
                "escape" if !event.is_held => {
                    if self.confirm_close {
                        self.run(Action::Stay, window, cx);
                    } else if self.may_close(cx) {
                        window.remove_window();
                    }
                }
                "tab" | "down" | "up" => {
                    let actions = self.actions();
                    let previous = key.key == "up" || (key.key == "tab" && key.modifiers.shift);
                    let index = actions.iter().position(|a| Some(*a) == self.selected);
                    let n = actions.len();
                    let next = if previous { (index.unwrap_or(0) + n - 1) % n }
                        else { index.map_or(0, |i| (i + 1) % n) };
                    self.selected = Some(actions[next]);
                    if let Some(i) = self.body_rows().iter().position(|row| row.owns(actions[next])) {
                        self.scroll.scroll_to_item(i);
                    }
                }
                "enter" | "space" if !event.is_held => {
                    if let Some(action) = self.selected { self.run(action, window, cx); }
                }
                "left" | "right" => {
                    let forward = key.key == "right";
                    match self.selected {
                        Some(Action::Choose(choice)) => {
                            let next = Action::Choose(choice.adjacent(forward));
                            if self.enabled(next) {
                                self.selected = Some(next);
                                self.run(next, window, cx);
                            }
                        }
                        Some(Action::Step(field, _)) if !field.is_toggle() => {
                            self.run(Action::Step(field, forward), window, cx);
                        }
                        _ => return,
                    }
                }
                _ => return,
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn button(
        &self, action: Action, label: &str, t: Theme, cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = self.enabled(action);
        let id = match action {
            Action::Page(p) => p as usize,
            Action::Find => 107,
            Action::Step(f, forward) => 10 + (f as usize) * 2 + (forward as usize),
            Action::Choose(Choice::Material(value)) => 50 + value as usize,
            Action::Choose(Choice::Layout(value)) => 60 + value as usize,
            Action::Record => 100,
            Action::Wallpaper(command) => 120 + command as usize,
            Action::Browse => 105,
            Action::Paste => 106,
            Action::Remove(id) => 200 + id,
            Action::Revert => 101,
            Action::Save => 102,
            Action::Stay => 103,
            Action::Discard => 104,
        };
        let focused = enabled && self.finder.is_none() && self.selected == Some(action);
        let tab = matches!(action, Action::Page(_));
        let step = matches!(action, Action::Step(_, _));
        let toggle = matches!(action, Action::Step(field, _) if field.is_toggle());
        let sample = match action {
            Action::Choose(Choice::Material(value)) => Some(value),
            _ => None,
        };
        let selected = match action {
            Action::Page(page) => self.page == page,
            Action::Choose(value) => Choice::current(value.field(), self.draft.edit) == Some(value),
            _ => false,
        };
        let primary = action == Action::Save && enabled;
        let (bg, border, fg) = if !enabled {
            (rgba(0), if tab || toggle { rgba(0) } else { t.divider }, t.text_faint)
        } else if primary {
            (t.accent, t.accent, t.accent_fg)
        } else if tab {
            if selected { (t.sel, rgba(0), t.focus) } else { (rgba(0), rgba(0), t.text_dim) }
        } else if action == Action::Find {
            (t.bg_raised, t.divider, t.text_dim)
        } else if toggle {
            (rgba(0), rgba(0), t.text_dim)
        } else if selected {
            (t.sel, t.focus, t.focus)
        } else {
            (t.bg_opaque, t.border_strong, t.text)
        };
        let (hover, press) = match (primary, t.mode) {
            (true, ThemeMode::Light) => (rgb(0x363e4c), rgb(0x12161e)),
            (true, ThemeMode::Dark) => (rgb(0xffffff), rgb(0xc3cad5)),
            _ => (t.hover, t.pressed),
        };
        let mut button = div().id(("settings-action", id))
            .h(px(32.)).flex().items_center().justify_center()
            .text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM)
            .rounded(px(7.)).border_1().border_color(border).bg(bg).text_color(fg);
        if let Some(material) = sample {
            button = button.w_full().h(px(78.)).flex_col().gap(px(5.)).p(px(6.))
                .child(studio::swatch(material))
                .child(div().flex().items_center().gap(px(4.))
                    .child(div().size(px(13.)).rounded(px(7.)).border_1()
                        .border_color(if selected { fg } else { t.track })
                        .flex().items_center().justify_center()
                        .when(selected, |dot| dot.child(div().size(px(7.)).rounded(px(4.)).bg(fg))))
                    .child(label.to_owned()));
        } else if let Action::Page(page) = action {
            button = button.w_full().justify_start().gap(px(6.)).px(px(6.))
                .when(selected, |b| b.font_weight(FontWeight::SEMIBOLD))
                .child(glyph(page.icon(), 15., fg))
                .child(div().flex_1().whitespace_nowrap().child(label.to_owned()))
                .when(self.draft.page_changed(page), |b| b
                    .child(div().size(px(5.)).rounded_full().bg(t.focus).flex_shrink_0()));
        } else if action == Action::Find {
            button = button.px(px(9.)).gap(px(7.))
                .child(glyph("search.svg", 14., fg)).child(label.to_owned())
                .child(div().ml(px(12.)).text_size(px(11.5)).child("Ctrl+F"));
        } else if toggle {
            let on = label == "On";
            let track = if !enabled { t.border_strong } else if on { t.focus } else { t.track };
            let thumb = if !enabled { t.bg_opaque } else if on { t.accent_fg } else { rgb(0xffffff) };
            let thumb = div().size(px(14.)).rounded(px(7.)).bg(thumb);
            let thumb = if self.animated_toggle == Some(action) {
                let from = if on { -16.0 } else { 16.0 };
                thumb
                    .with_animation(
                        ("settings-toggle", id * 2 + usize::from(on)),
                        Animation::new(std::time::Duration::from_millis(120)),
                        move |thumb, t| thumb.relative().left(px(from * (1.0 - t))),
                    )
                    .into_any_element()
            } else {
                thumb.into_any_element()
            };
            button = button.w(px(48.))
                .child(div().w(px(36.)).h(px(20.)).px(px(3.)).flex().items_center()
                    .when(on, |track| track.justify_end())
                    .rounded(px(10.)).bg(track)
                    .child(thumb));
        } else {
            button = button
                .when(step, |b| b.w(px(32.)).text_size(px(17.)))
                .when(!step, |b| b.px(px(13.)))
                .when(matches!(action, Action::Choose(_)), |b| b.w(px(94.)))
                .when(matches!(action, Action::Save | Action::Revert), |b| b.min_w(px(84.)))
                .child(label.to_owned());
        }
        let button = button.when(enabled, |b| {
            b.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press))
                .on_click(cx.listener(move |view, e: &ClickEvent, window, cx| {
                    if e.standard_click() {
                        view.selected = None;
                        view.run(action, window, cx);
                    }
                }))
        });
        // An outside ring with an opaque gap works even on a filled primary
        // action. Reserving the ring at rest keeps every hit target stationary.
        div().flex().flex_col().p(px(2.)).rounded(px(11.)).border_2()
            .border_color(if focused { t.focus } else { rgba(0) })
            .when(sample.is_some(), |b| b.flex_1().min_w(px(0.)))
            .when(sample.is_none(), |b| b.flex_shrink_0())
            .child(button)
            .into_any_element()
    }

    fn row(&self, field: Field, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let value = field.value(self.draft.edit);
        let hint = match field {
            Field::Dock => Some(self.draft.dock_hint()),
            Field::AutoHide if !self.draft.edit.dock_enabled && self.draft.status != "comparison" =>
                Some("Turn on Dock to use auto-hide."),
            _ => field_hint(field),
        };
        let row = div().flex().flex_shrink_0().w_full().border_b_1().border_color(t.divider);
        if field == Field::Material {
            let mut choices = div().flex().w_full().gap(px(4.));
            for choice in Choice::MATERIALS {
                choices = choices.child(self.button(Action::Choose(choice), choice.label(), t, cx));
            }
            return row.flex_col().gap(px(3.)).pt(px(4.)).pb(px(9.))
                .child(div().font_weight(FontWeight::MEDIUM).child(field.title()))
                .child(choices)
                .when(self.draft.edit.panel_background == crate::config::PanelBackground::Glass, |r| {
                    r.child(div().text_size(px(13.)).text_color(t.text_dim)
                        .child("Enable capture per surface. Frames stay local and are never saved. Windows may ask to hide the capture border."))
                })
                .into_any_element();
        }
        let mut row = row.items_center().justify_between().min_h(px(52.)).py(px(6.)).gap(px(12.))
            .child(div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(2.))
                .child(div().font_weight(FontWeight::MEDIUM).child(field.title()))
                .when_some(hint, |b, hint| {
                    b.child(div().text_size(px(12.5)).line_height(px(17.)).text_color(t.text_dim).child(hint))
                }));
        if field.is_toggle() {
            row = row.child(self.button(Action::Step(field, true), &value, t, cx));
        } else if field == Field::Layout {
            let mut choices = div().flex().items_center().flex_shrink_0();
            for choice in Choice::LAYOUTS {
                choices = choices.child(self.button(Action::Choose(choice), choice.label(), t, cx));
            }
            row = row.child(choices);
        } else {
            let count = matches!(field, Field::Pins | Field::Results);
            row = row.child(div().flex().items_center().flex_shrink_0()
                .child(self.button(Action::Step(field, false), if count { "−" } else { "‹" }, t, cx))
                .child(div().w(px(if count { 40. } else { 98. })).text_center().text_size(px(13.)).child(value))
                .child(self.button(Action::Step(field, true), if count { "+" } else { "›" }, t, cx)));
        }
        row.into_any_element()
    }

    fn shortcut(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.recording.is_some();
        let label = if recording { "Cancel" } else { self.draft.extra.shortcut.as_str() };
        div().flex().items_center().justify_between().min_h(px(54.)).flex_shrink_0()
            .py(px(8.)).gap(px(12.))
            .border_b_1().border_color(t.divider)
            .child(div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(2.))
                .child(div().font_weight(FontWeight::MEDIUM).child("Launcher shortcut"))
                .child(div().text_size(px(12.)).line_height(px(16.)).text_color(t.text_dim)
                    .child(if recording { "Press your shortcut. Escape cancels." }
                        else { "Select the shortcut to record a new one." })))
            .child(self.button(Action::Record, label, t, cx))
            .into_any_element()
    }

    fn folder_tools(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let count = self.draft.extra.folders.len();
        let detail = if count == 1 { "1 location".into() } else { format!("{count} locations") };
        div().flex().items_center().gap(px(8.)).flex_shrink_0().min_h(px(52.))
            .py(px(8.)).border_b_1().border_color(t.divider)
            .child(div().flex_1().min_w(px(0.)).text_color(t.text_dim).child(detail))
            .child(self.button(Action::Paste, "Paste path", t, cx))
            .child(self.button(Action::Browse, "Add folder", t, cx))
            .into_any_element()
    }

    fn folder(&self, id: usize, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(folder) = self.draft.extra.folders.iter().find(|f| f.id == id) else {
            return div().into_any_element();
        };
        div().flex().items_center().gap(px(10.)).min_h(px(48.)).flex_shrink_0()
            .py(px(6.)).border_b_1().border_color(t.divider)
            .child(glyph("command-folder.svg", 15., t.text_dim))
            .child(div().flex_1().min_w(px(0.)).text_size(px(12.5))
                .id(("root-path", id)).whitespace_nowrap().overflow_x_scroll().child(folder.path.clone()))
            .child(self.button(Action::Remove(id), "Remove", t, cx))
            .into_any_element()
    }

    fn status(&self) -> String {
        if self.confirm_close { return "Save changes before closing?".into(); }
        if self.picking { return if self.page == Page::Desktop { "Select a picture or video…" } else { "Select a folder…" }.into(); }
        if self.recording.is_some() { return "Listening for a shortcut. Escape cancels.".into(); }
        if self.draft.saving { return "Saving…".into(); }
        if let Some(error) = &self.draft.error { return error.clone(); }
        if self.draft.needs_persist {
            return "Taskbar restored for this session only. Save to persist.".into();
        }
        if self.draft.dirty() { return "Unsaved changes".into(); }
        if let Some(index) = self.index
            && (self.page == Page::Folders || !index.terminal())
        {
            return index.label().into();
        }
        if self.draft.applied { return "Saved".into(); }
        if self.page == Page::Folders && self.finder.is_none() {
            return "Keep at least one folder. Save to update the search index.".into();
        }
        String::new()
    }
}

impl Client for Settings {
    const ROLE: &'static str = "Settings";
    const NATIVE_FRAME: bool = true;

    fn surface(&mut self) -> &mut Surface {
        &mut self.surface
    }

    fn style(&self) -> (crate::config::PanelBackground, ThemeMode) {
        let panel = self.draft.edit.panel_background;
        (panel, ThemeMode::for_panel(panel, self.system, None))
    }
}

impl Settings {
    fn dashboard(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let title = if self.page == Page::Folders { "Indexed folders" } else { self.page.label() };
        let header = div().h(px(studio::HEADER_HEIGHT)).flex().items_center().justify_between()
            .flex_shrink_0().border_b_1().border_color(t.divider)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(22.)).line_height(px(28.)).child(title))
            .child(self.button(Action::Find, "Find a setting", t, cx));
        // Direct children are also the keyboard's scroll targets. Keep the
        // title and Find outside the list, including on short displays.
        let mut rows = div().id(("settings-rows", self.page as usize))
            .flex().flex_col().flex_1().min_w(px(0.)).min_h(px(0.)).pb(px(12.))
            .overflow_y_scroll().track_scroll(&self.scroll);
        for row in self.body_rows() {
            rows = rows.child(match row {
                BodyRow::Section(label) => div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD)
                    .pt(px(24.)).pb(px(4.)).text_color(t.text_dim).text_size(px(13.)).line_height(px(18.))
                    .child(label).into_any_element(),
                BodyRow::Field(field) => self.row(field, t, cx),
                BodyRow::Shortcut => self.shortcut(t, cx),
                BodyRow::Wallpaper => self.background_row(t, cx),
                BodyRow::FolderTools => self.folder_tools(t, cx),
                BodyRow::Folder(id) => self.folder(id, t, cx),
            });
        }
        let rows = if self.motion {
            rows.with_animation(("settings-page", self.page as usize),
                Animation::new(std::time::Duration::from_millis(135)),
                |rows, t| {
                    rows.opacity(1. - 0.18 * (1. - t).powi(3))
                        .relative()
                        .top(px(5.0 * (1. - t).powi(3)))
                }).into_any_element()
        } else { rows.into_any_element() };
        div().flex().flex_col().flex_1().min_w_0().min_h_0().child(header).child(rows).into_any_element()
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, mode) = self.style();
        let (t, fill) = studio::appearance(mode, self.draw_acrylic(window, cx));
        let viewport = window.viewport_size();
        let layout = studio::Layout::new(self.page, f32::from(viewport.width), f32::from(viewport.height));
        let mut navigation = div().flex().flex_shrink_0().bg(t.bg_raised)
            .border_color(t.divider)
            .when(layout.sidebar, |n| n.w(px(studio::RAIL)).flex_col().border_r_1().px(px(12.))
                .child(div().flex().items_center().gap(px(9.)).h(px(studio::HEADER_HEIGHT)).pl(px(10.))
                    .font_weight(FontWeight::SEMIBOLD).child(glyph("brand.svg", 18., t.text)).child("Settings")))
            .when(!layout.sidebar, |n| n.items_center().justify_center().h(px(studio::NAV_HEIGHT)).border_b_1());
        for page in Page::ALL {
            if layout.sidebar && page == Page::Launcher {
                navigation = navigation.child(div().h(px(1.)).mx(px(10.)).my(px(10.)).bg(t.divider));
            }
            let entry = self.button(Action::Page(page), page.label(), t, cx);
            navigation = navigation.child(div().flex().flex_col()
                .when(!layout.sidebar, |e| e.w(px(studio::tab_width(page))))
                .child(entry));
        }
        if layout.preview && self.finder.is_none() {
            navigation = navigation.child(div().flex_1())
                .child(div().pl(px(4.)).child(studio::desktop_preview(self.draft.edit, t)));
        }
        let body = div().flex().flex_1().min_h_0().px(px(layout.gutter))
            .child(if self.finder.is_some() { self.render_find(t, cx) } else { self.dashboard(t, cx) });

        let status = self.status();
        let show_footer = !status.is_empty() || self.draft.dirty();
        let mut footer = div().flex().items_center().gap(px(2.)).flex_shrink_0()
            .h(px(studio::FOOTER_HEIGHT)).px(px(layout.gutter))
            .border_t_1().border_color(t.divider)
            .child(div().id("settings-status").flex_1().min_w(px(0.)).max_h(px(42.))
                .overflow_y_scroll().text_size(px(12.5)).line_height(px(17.)).pr(px(8.))
                .text_color(if self.draft.error.is_some() && !self.confirm_close { t.danger } else { t.text_dim })
                .child(status));
        if self.confirm_close {
            footer = footer.child(self.button(Action::Stay, "Keep editing", t, cx))
                .child(self.button(Action::Discard, "Discard", t, cx))
                .child(self.button(Action::Save, "Save and close", t, cx));
        } else if self.draft.dirty() || self.draft.saving {
            footer = footer.child(self.button(Action::Revert, "Revert", t, cx))
                .child(self.button(Action::Save, "Save", t, cx));
        }
        let content = div().flex().flex_col().flex_1().min_w_0().min_h_0().child(body)
            .when(show_footer, |c| c.child(footer));
        div().size_full().flex().when(!layout.sidebar, |s| s.flex_col()).bg(fill)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_key_up(cx.listener(|view, _, _, _| view.echo.pending = None))
            .font_family(LauncherType::family()).text_size(px(14.)).line_height(px(19.)).text_color(t.text)
            .child(navigation).child(content)
    }
}

#[cfg(test)]
mod gpui_settings_view_tests {
    use super::{Action, BodyRow, CaptureEcho, Choice, Field, Page, dashboard_rows};

    #[test]
    fn direct_choices_wrap_in_visual_order_and_keep_one_keyboard_scroll_target() {
        let rows = [Page::Appearance, Page::Launcher].into_iter().flat_map(|p| dashboard_rows(p, [])).collect::<Vec<_>>();
        for options in [&Choice::MATERIALS[..], &Choice::LAYOUTS[..]] {
            for (i, &choice) in options.iter().enumerate() {
                let next = options[(i + 1) % options.len()];
                assert_eq!(choice.adjacent(true), next);
                assert_eq!(next.adjacent(false), choice);
                let action = Action::Choose(choice);
                let owner: Vec<_> = rows.iter().copied().filter(|row| row.owns(action)).collect();
                assert_eq!(owner, vec![BodyRow::Field(choice.field())]);
            }
        }
    }

    #[test]
    fn grouped_rows_keep_controls_in_order_and_map_keyboard_scroll() {
        for page in Page::ALL {
            let rows = dashboard_rows(page, [8, 3]);
            let fields: Vec<_> = rows.iter().filter_map(|row| match row {
                BodyRow::Field(field) => Some(*field),
                _ => None,
            }).collect();
            assert_eq!(fields.as_slice(), page.fields());
            for &field in page.fields() {
                let action = Action::Step(field, true);
                assert_eq!(rows.iter().filter(|row| row.owns(action)).count(), 1);
            }
        }
        let desktop = dashboard_rows(Page::Desktop, []);
        assert_eq!(desktop.iter().position(|row| row.owns(Action::Record)), Some(5));
        let folders = dashboard_rows(Page::Folders, [8, 3]);
        assert_eq!(folders.iter().position(|row| row.owns(Action::Paste)), Some(0));
        assert_eq!(folders.iter().position(|row| row.owns(Action::Remove(3))), Some(2));
        assert!(!folders.iter().any(|row| row.owns(Action::Remove(0))));
        assert!(!folders.iter().any(|row| row.owns(Action::Step(Field::Dock, true))));
    }

    #[test]
    fn both_delivery_orders_consume_exactly_the_recording_key() {
        let mut echo = CaptureEcho::default();
        echo.recorded("Ctrl+F");
        assert!(echo.consume(false, "f", true));
        assert!(!echo.consume(false, "f", true));

        let mut echo = CaptureEcho::default();
        assert!(echo.consume(true, "s", true));
        echo.recorded("Ctrl+S");
        assert!(!echo.consume(false, "s", true)); // a new intentional Save

        let mut echo = CaptureEcho::default();
        echo.recorded("Ctrl+S");
        assert!(echo.consume(false, "s", true));
        assert!(!echo.consume(false, "s", true));

        echo.recorded("");
        assert!(echo.consume(false, "escape", false));
        assert!(!echo.consume(false, "escape", false));
    }
}
