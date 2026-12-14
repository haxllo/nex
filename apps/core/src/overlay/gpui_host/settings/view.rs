use super::model::{Draft, Field, Page};
use super::{Feedback, OverlayEvent, Sender, SystemTheme};
use crate::overlay::gpui_theme::{LauncherType, Theme, ThemeMode};
use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, FontWeight, KeyDownEvent, Render, Window,
    ScrollHandle, StatefulInteractiveElement, div, prelude::*, px,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Page(Page),
    Step(Field, bool),
    More,
    Revert,
    Save,
    Stay,
    Discard,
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
    on_exit: Option<OverlayEvent>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        if let Some(event) = self.on_exit.take() {
            let _ = self.events.send(event);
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
            on_exit: None,
        }
    }

    pub fn opened(&mut self) {
        self.on_exit = Some(OverlayEvent::SettingsClosed);
    }

    pub fn receive(&mut self, feedback: Feedback, cx: &mut Context<Self>) {
        self.draft.receive(feedback);
        if !self.draft.dirty() { self.confirm_close = false; }
        cx.notify();
    }

    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.draft.saving { return false; }
        if !self.draft.dirty() { return true; }
        self.confirm_close = true;
        self.selected = Some(Action::Stay);
        cx.notify();
        false
    }

    fn enabled(&self, action: Action) -> bool {
        if self.confirm_close { return matches!(action, Action::Stay | Action::Discard); }
        match action {
            Action::Page(_) => true,
            Action::Step(field, forward) => self.draft.enabled(field, forward),
            Action::More => !self.draft.saving && !self.draft.dirty(),
            Action::Revert => !self.draft.saving && self.draft.edit != self.draft.saved,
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
                if let Some(body) = self.draft.begin_save()
                    && self.events.send(OverlayEvent::SaveSettings(body)).is_err()
                {
                    self.draft.receive(Feedback::Saved(Err("Nex is no longer running.".into())));
                }
            }
            Action::Stay => {
                self.selected = None;
                self.confirm_close = false;
            }
            Action::Discard => window.remove_window(),
            Action::More => {
                // The runtime builds a new snapshot only after this editor
                // is gone. Do not reopen the launcher between the two windows.
                self.on_exit = Some(OverlayEvent::OpenAdvancedSettings);
                window.remove_window();
            }
        }
        cx.notify();
    }

    fn actions(&self) -> Vec<Action> {
        if self.confirm_close { return vec![Action::Stay, Action::Discard]; }
        let mut result = Page::ALL.map(Action::Page).to_vec();
        for &field in self.page.fields() {
            if !field.is_toggle() { result.push(Action::Step(field, false)); }
            result.push(Action::Step(field, true));
        }
        result.extend([Action::More, Action::Revert, Action::Save]);
        result.retain(|a| self.enabled(*a));
        result
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.alt || key.modifiers.platform { return; }
        if key.modifiers.control {
            if key.key != "s" || event.is_held { return; }
            self.run(Action::Save, window, cx);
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
                    if let Action::Step(field, _) = actions[next]
                        && let Some(i) = self.page.fields().iter().position(|f| *f == field)
                    {
                        self.scroll.scroll_to_item(i);
                    }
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
            Action::More => 100,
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
            .h(px(53.)).w_full().border_b_1().border_color(t.divider)
            .child(div().flex().flex_col().gap(px(2.))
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

    fn status(&self) -> String {
        if self.confirm_close { return "Discard unsaved changes?".into(); }
        if self.draft.saving { return "Saving…".into(); }
        if let Some(error) = &self.draft.error { return error.clone(); }
        if self.draft.needs_persist {
            return "Taskbar restored for this session only. Save to persist.".into();
        }
        if self.draft.dirty() { return "Save or revert before opening more settings.".into(); }
        if self.draft.applied { return "Saved".into(); }
        "Hotkey, folders and indexing are in More settings.".into()
    }
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::for_mode(ThemeMode::for_panel(self.draft.edit.panel_background, self.system, None));
        let mut tabs = div().flex().items_center().gap(px(6.)).h(px(62.)).flex_shrink_0();
        for p in Page::ALL {
            tabs = tabs.child(self.button(Action::Page(p), p.label(), self.page == p, t, cx));
        }
        let mut rows = div().id(("settings-rows", self.page as usize))
            .flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.scroll);
        for &field in self.page.fields() {
            rows = rows.child(self.row(field, t, cx));
        }
        let footer = div().flex().items_center().gap(px(8.)).flex_shrink_0().h(px(56.));
        let footer = if self.confirm_close {
            footer.child(self.button(Action::Stay, "Keep editing", true, t, cx))
                .child(self.button(Action::Discard, "Discard", false, t, cx))
        } else {
            footer.child(self.button(Action::More, "More settings", false, t, cx))
                .child(div().flex_1())
                .child(self.button(Action::Revert, "Revert", false, t, cx))
                .child(self.button(Action::Save, "Save changes", true, t, cx))
        };
        div().size_full().flex().flex_col().px(px(22.)).bg(t.bg_opaque)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .font_family(LauncherType::FAMILY).text_size(px(13.)).text_color(t.text)
            .child(tabs)
            .child(rows)
            .child(div().id("settings-status").max_h(px(52.)).overflow_y_scroll().pt(px(8.))
                .flex_shrink_0().text_size(px(12.))
                .text_color(if self.draft.error.is_some() { t.danger } else { t.text_dim })
                .child(self.status()))
            .child(footer)
    }
}
