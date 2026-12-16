use super::model::{Draft, Field, Page};
use super::watch;
use crate::overlay::host::gpui_recording::Lease;
use raw_window_handle::HasWindowHandle;
use super::{Feedback, OverlayEvent, Sender, SystemTheme};
use crate::overlay::gpui_theme::{LauncherType, Theme, ThemeMode};
use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, FontWeight, KeyDownEvent, Render, Window,
    PathPromptOptions, ScrollHandle, StatefulInteractiveElement, Task, div, prelude::*, px,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Page(Page),
    Step(Field, bool),
    Record,
    Browse,
    Paste,
    Remove(usize),
    Revert,
    Save,
    Stay,
    Discard,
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
                if view.recording.take().is_some() { cx.notify(); }
            }
        }).detach();
        let editor = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            editor.update(cx, |view, cx| view.may_close(cx)).unwrap_or(true)
        });
        Self {
            draft, system, events, focus,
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

    fn actions(&self) -> Vec<Action> {
        if self.confirm_close { return vec![Action::Stay, Action::Discard, Action::Save]; }
        let mut result = Page::ALL.map(Action::Page).to_vec();
        for &field in self.page.fields() {
            if !field.is_toggle() { result.push(Action::Step(field, false)); }
            result.push(Action::Step(field, true));
        }
        if self.page == Page::Desktop { result.push(Action::Record); }
        if self.page == Page::Folders {
            result.extend([Action::Paste, Action::Browse]);
            result.extend(self.draft.extra.folders.iter().map(|f| Action::Remove(f.id)));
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
                    let row = match actions[next] {
                        Action::Step(field, _) => self.page.fields().iter().position(|f| *f == field),
                        Action::Record => Some(self.page.fields().len()),
                        Action::Browse | Action::Paste => Some(0),
                        Action::Remove(id) => self.draft.extra.folders.iter()
                            .position(|f| f.id == id).map(|i| i + 1),
                        _ => None,
                    };
                    if let Some(i) = row { self.scroll.scroll_to_item(i); }
                }
                "enter" | "space" if !event.is_held => {
                    if let Some(action) = self.selected { self.run(action, window, cx); }
                }
                "left" | "right" => {
                    if let Some(Action::Step(field, _)) = self.selected
                        && !field.is_toggle()
                    {
                        self.run(Action::Step(field, key.key == "right"), window, cx);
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
        &self, action: Action, label: &str, selected: bool, t: Theme, cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = self.enabled(action);
        let id = match action {
            Action::Page(p) => p as usize,
            Action::Step(f, forward) => 10 + (f as usize) * 2 + (forward as usize),
            Action::Record => 100,
            Action::Browse => 105,
            Action::Paste => 106,
            Action::Remove(id) => 200 + id,
            Action::Revert => 101,
            Action::Save => 102,
            Action::Stay => 103,
            Action::Discard => 104,
        };
        let strong = enabled && selected;
        div()
            .id(("settings-action", id))
            .h(px(30.)).min_w(px(34.)).px(px(11.))
            .flex().items_center().justify_center().flex_shrink_0()
            .when(matches!(action, Action::Page(_)), |b| b.w_full().h(px(34.)).justify_start())
            .rounded(t.r_md).border_1()
            .border_color(if self.selected == Some(action) { t.accent } else { t.border_strong })
            .bg(if strong { t.accent } else { t.bg_raised })
            .text_color(if strong { t.accent_fg } else if enabled { t.text } else { t.text_faint })
            .font_weight(FontWeight::MEDIUM)
            .child(label.to_owned())
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(|s| s.border_color(t.text_dim))
                    .on_click(cx.listener(move |view, e: &ClickEvent, window, cx| {
                        if e.standard_click() {
                            view.selected = None;
                            view.run(action, window, cx);
                        }
                    }))
            })
            .into_any_element()
    }

    fn row(&self, field: Field, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let value = field.value(self.draft.edit);
        let mut row = div().flex().items_center().justify_between().flex_shrink_0()
            .min_h(px(53.)).w_full().py(px(9.)).gap(px(12.)).border_b_1().border_color(t.divider)
            .child(div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(2.))
                .child(div().font_weight(FontWeight::MEDIUM).child(field.title()))
                .when(field == Field::Dock, |b| {
                    b.child(div().text_size(px(11.5)).text_color(t.text_dim).child(self.draft.dock_hint()))
                }));
        if field.is_toggle() {
            row = row.child(self.button(Action::Step(field, true), &value, value == "On", t, cx));
        } else {
            let count = matches!(field, Field::Pins | Field::Results);
            row = row.child(div().flex().items_center()
                .child(self.button(Action::Step(field, false), if count { "−" } else { "‹" }, false, t, cx))
                .child(div().w(px(106.)).text_center().child(value))
                .child(self.button(Action::Step(field, true), if count { "+" } else { "›" }, false, t, cx)));
        }
        row.into_any_element()
    }

    fn shortcut(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.recording.is_some();
        let label = if recording { "Cancel" } else { self.draft.extra.shortcut.as_str() };
        div().flex().items_center().justify_between().h(px(53.)).flex_shrink_0()
            .border_b_1().border_color(t.divider)
            .child(div().flex().flex_col().gap(px(2.))
                .child("Launcher shortcut")
                .child(div().text_size(px(11.5)).text_color(t.text_dim)
                    .child(if recording { "Press your shortcut. Escape cancels." }
                        else { "Select the shortcut to record a new one." })))
            .child(self.button(Action::Record, label, recording, t, cx))
            .into_any_element()
    }

    fn folders(&self, t: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let header = div().flex().items_center().gap(px(8.)).flex_shrink_0().h(px(55.))
            .child(div().flex_1().child("Folders indexed for file search"))
            .child(self.button(Action::Paste, "Paste path", false, t, cx))
            .child(self.button(Action::Browse, "Add folder", false, t, cx));
        let mut rows = vec![header.into_any_element()];
        for folder in &self.draft.extra.folders {
            let path = folder.path.clone();
            rows.push(div().flex().items_center().gap(px(10.)).min_h(px(46.)).flex_shrink_0()
                .border_b_1().border_color(t.divider)
                .child(div().flex_1().min_w(px(0.)).text_size(px(12.5))
                    .id(("root-path", folder.id)).whitespace_nowrap().overflow_x_scroll().child(path))
                .child(self.button(Action::Remove(folder.id), "Remove", false, t, cx))
                .into_any_element());
        }
        rows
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
        "Ready".into()
    }
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::for_mode(ThemeMode::for_panel(self.draft.edit.panel_background, self.system, None));
        let mut navigation = div().w(px(140.)).flex_shrink_0().h_full()
            .flex().flex_col().gap(px(6.)).px(px(12.)).pt(px(18.))
            .border_r_1().border_color(t.divider).bg(t.bg_raised)
            .child(div().px(px(10.)).pb(px(10.)).font_weight(FontWeight::SEMIBOLD)
                .text_size(px(15.)).child("Settings"));
        for p in Page::ALL {
            navigation = navigation.child(self.button(Action::Page(p), p.label(), self.page == p, t, cx));
        }
        let description = match self.page {
            Page::Desktop => "Set up the AppBar, Dock, and launcher shortcut.",
            Page::Launcher => "Choose how the launcher looks and how results are arranged.",
            Page::Search => "Choose what Nex searches and how many results it shows.",
            Page::Folders => "Choose which folders appear in file search.",
        };
        let heading = div().flex().flex_col().gap(px(4.)).flex_shrink_0()
            .pt(px(18.)).pb(px(12.)).border_b_1().border_color(t.divider)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(22.)).child(self.page.label()))
            .child(div().text_size(px(12.)).text_color(t.text_dim).child(description));
        let mut rows = div().id(("settings-rows", self.page as usize))
            .flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.scroll);
        for &field in self.page.fields() {
            rows = rows.child(self.row(field, t, cx));
        }
        if self.page == Page::Desktop { rows = rows.child(self.shortcut(t, cx)); }
        if self.page == Page::Folders { rows = rows.children(self.folders(t, cx)); }
        let footer = div().flex().items_center().gap(px(8.)).flex_shrink_0().h(px(56.));
        let footer = if self.confirm_close {
            footer.child(self.button(Action::Stay, "Keep editing", true, t, cx))
                .child(self.button(Action::Discard, "Discard", false, t, cx))
                .child(self.button(Action::Save, "Save and close", false, t, cx))
        } else {
            footer.child(div().text_size(px(12.)).text_color(t.text_dim)
                    .child(concat!("Nex v", env!("CARGO_PKG_VERSION"))))
                .child(div().flex_1())
                .child(self.button(Action::Revert, "Revert", false, t, cx))
                .child(self.button(Action::Save, "Save changes", true, t, cx))
        };
        div().size_full().flex().bg(t.bg_opaque)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_key_up(cx.listener(|view, _, _, _| view.echo.pending = None))
            .font_family(LauncherType::family()).text_size(px(13.)).text_color(t.text)
            .child(navigation)
            .child(div().flex().flex_col().flex_1().min_w(px(0.)).min_h(px(0.)).h_full().px(px(18.))
                .child(heading)
                .child(rows)
                .child(div().id("settings-status").max_h(px(52.)).overflow_y_scroll().pt(px(8.))
                    .border_t_1().border_color(t.divider)
                    .flex_shrink_0().text_size(px(12.))
                    .text_color(if self.draft.error.is_some() { t.danger } else { t.text_dim })
                    .child(self.status()))
                .child(footer))
    }
}

#[cfg(test)]
mod gpui_capture_echo_tests {
    use super::CaptureEcho;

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
