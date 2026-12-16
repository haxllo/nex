use super::model::{Choice, Draft, Field, Page};
use super::studio;
use super::surface::{self, Request, Surface};
use super::watch;
use crate::overlay::host::gpui_recording::Lease;
use raw_window_handle::HasWindowHandle;
use super::{Feedback, OverlayEvent, Sender, SystemTheme};
use crate::overlay::gpui_chrome::glyph;
use crate::overlay::gpui_theme::{LauncherType, Theme, ThemeMode};
use crate::{config::PanelBackground, overlay::refraction::launcher::settings as optical};
use std::time::Duration;
use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, FontWeight, KeyDownEvent, Render, Window,
    PathPromptOptions, ScrollHandle, StatefulInteractiveElement, Task, div, prelude::*, px, rgb, rgba,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Page(Page),
    Step(Field, bool),
    Choose(Choice),
    Record,
    Browse,
    Paste,
    Remove(usize),
    Revert,
    Save,
    Stay,
    Discard,
}

/// Keep the visual rows and the keyboard's scroll targets in one order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyRow {
    Section(&'static str),
    Field(Field),
    Shortcut,
    FolderTools,
    Folder(usize),
}

impl BodyRow {
    fn owns(self, action: Action) -> bool {
        match (self, action) {
            (Self::Field(field), Action::Step(target, _)) => target == field,
            (Self::Field(field), Action::Choose(choice)) => choice.field() == field,
            (Self::Shortcut, Action::Record) => true,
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
        let label = match field {
            Bar | Dock | AutoHide => "Desktop",
            Startup => "Startup & shortcut",
            Material | Layout | Grid => "Launcher",
            Fill | Pins => "Quick Launch",
            Mode | Files | Folders | Results => "Search",
            Dsl | Provider => "Search behavior",
        };
        if section != Some(label) {
            rows.push(Section(label));
            section = Some(label);
        }
        rows.push(BodyRow::Field(field));
    }
    if page == Page::Desktop {
        rows.push(Shortcut);
    }
    if page == Page::Folders {
        rows.extend([Section("Indexed folders"), BodyRow::FolderTools]);
        rows.extend(folders.into_iter().map(BodyRow::Folder));
    }
    rows
}

fn field_hint(field: Field) -> Option<&'static str> {
    match field {
        Field::Bar => Some("Keep menus and system controls at the top of the screen."),
        Field::AutoHide => Some("Move the pointer to the screen edge to reveal it."),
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
    pending: Option<&'static str>,
}

impl CaptureEcho {
    fn recorded(&mut self, combo: &str) {
        self.pending = match combo {
            "" => Some("escape"),
            "Ctrl+S" | "Ctrl+Shift+S" if !self.saw_save => Some("s"),
            _ => None,
        };
    }

    fn consume(&mut self, recording: bool, key: &str, ctrl: bool) -> bool {
        if recording {
            self.saw_save |= ctrl && key == "s";
            return true;
        }
        match self.pending.take() {
            Some("s") => ctrl && key == "s",
            Some("escape") => key == "escape",
            _ => false,
        }
    }
}

pub(super) struct Settings {
    draft: Draft,
    system: SystemTheme,
    surface: Surface,
    glass: optical::Glass,
    _glass_task: Option<Task<()>>,
    _policy_task: Task<()>,
    events: Sender<OverlayEvent>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    page: Page,
    selected: Option<Action>,
    confirm_close: bool,
    close_after_save: bool,
    opened: bool,
    picking: bool,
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
                view.recording = None;
                view.glass.invalidate();
            }
            cx.notify();
        }).detach();
        let editor = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            editor.update(cx, |view, cx| view.may_close(cx)).unwrap_or(true)
        });
        let changes = surface::changes();
        let policy_task = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |view, cx| {
                    view.system = crate::overlay::platform::detect_system_theme();
                    view.surface.invalidate();
                    view.glass.invalidate();
                    cx.notify();
                }).is_err() { break; }
            }
        });
        let glass_task = optical::configured().then(|| cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update(cx, |view, cx| {
                    if view.draft.edit.panel_background == PanelBackground::Glass
                        || view.glass.needs_covered_turn()
                    {
                        cx.notify();
                    }
                }).is_err() { break; }
            }
        }));
        let panel = draft.edit.panel_background;
        let mode = ThemeMode::for_panel(panel, system, None);
        let request = Request::new(super::hwnd(window), panel, mode);
        Self {
            draft, system, events, focus,
            surface: Surface::open(request, Request::apply),
            glass: optical::Glass::default(),
            _glass_task: glass_task,
            _policy_task: policy_task,
            scroll: ScrollHandle::new(),
            page: Page::Desktop,
            selected: None,
            confirm_close: false,
            close_after_save: false,
            opened: false,
            picking: false,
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
        self.glass.invalidate();
        if self.glass.capture_stopped() {
            self.prompt_for_folder(cx);
            return;
        }
        // The worker closes its WGC frame pool and session before opening a
        // modal file picker. Never block GPUI or start the picker on timeout.
        cx.spawn(async move |this, cx| {
            for _ in 0..40 {
                cx.background_executor().timer(Duration::from_millis(40)).await;
                let pending = this.update(cx, |view, cx| {
                    if !view.picking { return false; }
                    if !view.glass.capture_stopped() { return true; }
                    view.prompt_for_folder(cx);
                    false
                });
                if !matches!(pending, Ok(true)) { return; }
            }
            let _ = this.update(cx, |view, cx| {
                view.picking = false;
                view.draft.error = Some("Glass did not pause. Try the folder picker again.".into());
                cx.notify();
            });
        }).detach();
    }

    fn prompt_for_folder(&mut self, cx: &mut Context<Self>) {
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
            Action::Page(_) => true,
            Action::Choose(choice) => self.page == Page::Launcher && self.draft.enabled(choice.field(), true),
            Action::Step(field, forward) => self.draft.enabled(field, forward),
            Action::Record | Action::Browse | Action::Paste => !self.draft.saving,
            Action::Remove(id) => !self.draft.saving && self.draft.extra.folders.len() > 1
                && self.draft.extra.folders.iter().any(|folder| folder.id == id),
            Action::Revert => !self.draft.saving && self.draft.changed(),
            Action::Save => !self.draft.saving && self.draft.dirty(),
            Action::Stay | Action::Discard => false,
        }
    }

    fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled(action) { return; }
        match action {
            Action::Page(page) => {
                self.page = page;
                self.scroll = ScrollHandle::new();
            }
            Action::Step(field, forward) => self.draft.change(field, forward),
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
        if key.modifiers.control {
            if event.is_held { return; }
            match key.key.as_str() {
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
            Action::Step(f, forward) => 10 + (f as usize) * 2 + (forward as usize),
            Action::Choose(Choice::Material(value)) => 50 + value as usize,
            Action::Choose(Choice::Layout(value)) => 60 + value as usize,
            Action::Record => 100,
            Action::Browse => 105,
            Action::Paste => 106,
            Action::Remove(id) => 200 + id,
            Action::Revert => 101,
            Action::Save => 102,
            Action::Stay => 103,
            Action::Discard => 104,
        };
        let focused = enabled && self.selected == Some(action);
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
        } else if toggle {
            let on = label == "On";
            let track = if !enabled { t.border_strong } else if on { t.focus } else { t.track };
            let thumb = if !enabled { t.bg_opaque } else if on { t.accent_fg } else { rgb(0xffffff) };
            button = button.w(px(48.))
                .child(div().w(px(36.)).h(px(20.)).px(px(3.)).flex().items_center()
                    .when(on, |track| track.justify_end())
                    .rounded(px(10.)).bg(track)
                    .child(div().size(px(14.)).rounded(px(7.)).bg(thumb)));
        } else {
            button = button
                .when(step, |b| b.w(px(32.)).text_size(px(17.)))
                .when(!step, |b| b.px(px(13.)))
                .when(tab, |b| b.min_w(px(91.)))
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
        let hint = if field == Field::Dock { Some(self.draft.dock_hint()) } else { field_hint(field) };
        let row = div().flex().flex_shrink_0().w_full().border_b_1().border_color(t.divider);
        if field == Field::Material {
            let mut choices = div().flex().w_full().gap(px(4.));
            for choice in Choice::MATERIALS {
                choices = choices.child(self.button(Action::Choose(choice), choice.label(), t, cx));
            }
            return row.flex_col().gap(px(3.)).pt(px(4.)).pb(px(9.))
                .child(div().font_weight(FontWeight::MEDIUM).child(field.title()))
                .child(choices)
                .when(self.draft.edit.panel_background == PanelBackground::Glass && !self.glass.live(), |r| {
                    r.child(div().text_size(px(12.)).line_height(px(17.)).text_color(t.text_dim)
                        .child(if self._glass_task.is_none() {
                            "Live Glass preview is off. Settings uses a solid background."
                        } else if self.glass.failed() {
                            "Glass is unavailable here. Settings uses a solid background."
                        } else {
                            "Solid until a live Glass surface is ready."
                        }))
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
        if self.picking { return "Select a folder…".into(); }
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
        if self.page == Page::Folders {
            return "Keep at least one folder. Save to update the search index.".into();
        }
        String::new()
    }
}

impl Settings {
    fn requested_acrylic(&self, window: &Window) -> Request {
        let panel = self.draft.edit.panel_background;
        let mode = ThemeMode::for_panel(panel, self.system, None);
        Request::new(super::hwnd(window), acrylic_panel(panel, self.glass.owns_layer()), mode)
    }

    fn glass_target(&self, window: &Window) -> Option<optical::Placement> {
        if self._glass_task.is_none() || !self.opened || self.picking
            || self.draft.edit.panel_background != PanelBackground::Glass
        {
            return None;
        }
        let size = window.viewport_size();
        optical::Placement::measure(
            super::hwnd(window)?,
            (f32::from(size.width), f32::from(size.height)),
            window.scale_factor(),
            self.system == SystemTheme::Dark,
        )
    }
}

fn acrylic_panel(panel: PanelBackground, glass_retains_lower_tree: bool) -> PanelBackground {
    // Do not show system Acrylic through the last Glass frame during release.
    if glass_retains_lower_tree && panel == PanelBackground::Acrylic {
        PanelBackground::Black
    } else {
        panel
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.draft.edit.panel_background;
        let mode = ThemeMode::for_panel(panel, self.system, None);
        let glass = self.glass_target(window);
        self.glass.observe(glass);
        let request = self.requested_acrylic(window);
        if let Some(ticket) = self.surface.begin(request) {
            let weak = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let current = view.requested_acrylic(window);
                    if view.surface.finish(ticket, current, Request::apply) {
                        cx.notify();
                    }
                });
            });
            window.request_animation_frame();
        }
        if self.glass.needs_covered_turn() && !self.glass.live() {
            let weak = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let current = view.glass_target(window);
                    if let Some(hwnd) = super::hwnd(window)
                        && !view.surface.live()
                    {
                        let old = view.glass.owns_layer();
                        view.glass.covered(hwnd, current);
                        if old != view.glass.owns_layer() { cx.notify(); }
                    }
                });
            });
            window.request_animation_frame();
        }
        let (t, fill) = studio::appearance(mode, self.glass.live() || self.surface.live());
        let viewport = window.viewport_size();
        let layout = studio::Layout::new(self.page, f32::from(viewport.width), f32::from(viewport.height));
        let mut navigation = div().flex().items_center().justify_center().gap(px(3.))
            .flex_shrink_0().h(px(studio::NAV_HEIGHT)).border_b_1().border_color(t.divider);
        for page in Page::ALL {
            navigation = navigation.child(self.button(Action::Page(page), page.label(), t, cx));
        }

        // Titles, groups and controls remain direct children of the scroll
        // surface. The diagram cannot change the keyboard's item indices.
        let mut rows = div().id(("settings-rows", self.page as usize))
            .flex().flex_col().flex_1().min_w(px(0.)).min_h(px(0.)).pb(px(12.))
            .overflow_y_scroll().track_scroll(&self.scroll);
        for (index, row) in self.body_rows().into_iter().enumerate() {
            rows = rows.child(match row {
                BodyRow::Section(label) => div().flex_shrink_0().font_weight(FontWeight::SEMIBOLD)
                    .when(index == 0, |b| b.pt(px(19.)).pb(px(8.)).text_size(px(25.)).line_height(px(31.)))
                    .when(index != 0, |b| b.pt(px(16.)).pb(px(3.)).text_size(px(16.)).line_height(px(21.)))
                    .child(label).into_any_element(),
                BodyRow::Field(field) => self.row(field, t, cx),
                BodyRow::Shortcut => self.shortcut(t, cx),
                BodyRow::FolderTools => self.folder_tools(t, cx),
                BodyRow::Folder(id) => self.folder(id, t, cx),
            });
        }
        let body = div().flex().flex_1().min_h(px(0.)).px(px(layout.gutter)).gap(px(studio::BODY_GAP))
            .child(rows)
            .when(layout.preview, |body| body.child(studio::desktop_preview(self.draft.edit, t)));

        let mut footer = div().flex().items_center().gap(px(2.)).flex_shrink_0()
            .h(px(studio::FOOTER_HEIGHT)).px(px(layout.gutter)).bg(t.bg_raised)
            .border_t_1().border_color(t.divider)
            .child(div().id("settings-status").flex_1().min_w(px(0.)).max_h(px(42.))
                .overflow_y_scroll().text_size(px(12.5)).line_height(px(17.)).pr(px(8.))
                .text_color(if self.draft.error.is_some() && !self.confirm_close { t.danger } else { t.text_dim })
                .child(self.status()));
        if self.confirm_close {
            footer = footer.child(self.button(Action::Stay, "Keep editing", t, cx))
                .child(self.button(Action::Discard, "Discard", t, cx))
                .child(self.button(Action::Save, "Save and close", t, cx));
        } else {
            footer = footer.child(self.button(Action::Revert, "Revert", t, cx))
                .child(self.button(Action::Save, "Save", t, cx));
        }
        div().size_full().flex().flex_col().bg(fill)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_key_up(cx.listener(|view, _, _, _| view.echo.pending = None))
            .font_family(LauncherType::family()).text_size(px(14.)).line_height(px(19.)).text_color(t.text)
            .child(navigation).child(body).child(footer)
    }
}

#[cfg(test)]
mod gpui_settings_view_tests {
    use super::{
        Action, BodyRow, CaptureEcho, Choice, Field, Page, PanelBackground, acrylic_panel,
        dashboard_rows,
    };

    #[test]
    fn acrylic_cannot_uncover_a_retiring_glass_tree() {
        use PanelBackground::{Acrylic, Black, Glass};
        assert_eq!(acrylic_panel(Acrylic, true), Black);
        assert_eq!(acrylic_panel(Acrylic, false), Acrylic);
        assert_eq!(acrylic_panel(Glass, true), Glass);
    }

    #[test]
    fn direct_choices_wrap_in_visual_order_and_keep_one_keyboard_scroll_target() {
        let rows = dashboard_rows(Page::Launcher, []);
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
        assert_eq!(desktop.iter().position(|row| row.owns(Action::Record)), Some(6));
        let folders = dashboard_rows(Page::Folders, [8, 3]);
        assert_eq!(folders.iter().position(|row| row.owns(Action::Paste)), Some(1));
        assert_eq!(folders.iter().position(|row| row.owns(Action::Remove(3))), Some(3));
        assert!(!folders.iter().any(|row| row.owns(Action::Remove(0))));
        assert!(!folders.iter().any(|row| row.owns(Action::Step(Field::Dock, true))));
    }

    #[test]
    fn both_delivery_orders_consume_exactly_the_recording_key() {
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
