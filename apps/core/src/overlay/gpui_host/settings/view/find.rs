//! Find controls in the settings catalogue. The draft stays on its original
//! page and scroll position until the user actually chooses a destination.
use super::*;
use crate::overlay::gpui_widgets::SearchInput;
use gpui::{Entity, Focusable, SharedString, Subscription};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hit {
    page: Page,
    row: BodyRow,
    title: &'static str,
}

fn aliases(field: Field) -> &'static str {
    match field {
        Field::Bar => "top menu bar system controls",
        Field::Dock => "windows taskbar replace restore",
        Field::AutoHide => "auto hide bottom edge",
        Field::Startup => "startup login sign in",
        Field::Material => "theme dark light black white acrylic liquid glass",
        Field::DockGlass | Field::LauncherGlass | Field::AppBarGlass | Field::AppBarDisplay =>
            "live refraction privacy permission",
        Field::Layout => "compact expanded view",
        Field::Grid => "layout tiles",
        Field::Fill => "quick launch auto fill autofill",
        Field::Pins => "quick launch pins pinned apps",
        Field::Mode => "default mode apps files folders clipboard actions",
        Field::Files => "show hide",
        Field::Folders => "show hide directories",
        Field::Results => "limit count",
        Field::Dsl => "dsl filters prefixes",
        Field::Provider => "engine google bing duckduckgo brave startpage ecosia yahoo custom",
    }
}

fn matches(query: &str) -> Vec<Hit> {
    let query = query.trim().to_ascii_lowercase();
    let mut hits = Vec::new();
    for page in Page::ALL {
        // Never index or expose the user's folder names or shortcut text.
        for row in dashboard_rows(page, []) {
            let (title, extra) = match row {
                BodyRow::Field(field) => (field.title(), aliases(field)),
                BodyRow::Shortcut => ("Launcher shortcut", "hotkey keyboard record"),
                BodyRow::Wallpaper => ("Wallpaper", "background picture photo video live web link"),
                BodyRow::FolderTools => ("Indexed folders", "add folder paste path discovery roots locations"),
                BodyRow::Section(_) | BodyRow::Folder(_) => continue,
            };
            let terms = format!("{} {title} {extra}", page.label()).to_ascii_lowercase();
            if query.split_whitespace().all(|word| terms.contains(word)) {
                hits.push(Hit { page, row, title });
            }
        }
    }
    // Prefer direct hits over synonyms. Keep visual order within each group.
    if !query.is_empty() {
        hits.sort_by_cached_key(|hit| {
            let title = hit.title.to_ascii_lowercase();
            if title == query { 0 } else if title.starts_with(&query) { 1 }
            else if title.contains(&query) { 2 } else { 3 }
        });
    }
    hits
}

pub(super) struct Finder {
    input: Entity<SearchInput>,
    _watch: Subscription,
    mode: ThemeMode,
    query: SharedString,
    hits: Vec<Hit>,
    selected: usize,
    scroll: ScrollHandle,
}

fn input_theme(mode: ThemeMode) -> Theme {
    let t = studio::palette(mode);
    Theme { bg: t.bg_opaque, text_faint: t.text_dim, ..t }
}

impl Settings {
    pub(super) fn begin_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = &self.finder {
            find.input.update(cx, |input, cx| input.select_all(cx));
            window.focus(&find.input.read(cx).focus_handle(cx));
            return;
        }
        let mode = self.style().1;
        let input = cx.new(|cx| SearchInput::local(input_theme(mode), "Find a setting", cx));
        let watch = cx.observe(&input, |view, editor, cx| {
            let Some(find) = &mut view.finder else { return };
            let editor = editor.read(cx);
            if editor.is_composing() || editor.content() == &find.query { return; }
            find.query = editor.content().clone();
            find.hits = matches(&find.query);
            find.selected = 0;
            find.scroll = ScrollHandle::new();
            cx.notify();
        });
        window.focus(&input.read(cx).focus_handle(cx));
        self.finder = Some(Finder {
            input, _watch: watch, mode, query: SharedString::default(),
            hits: matches(""), selected: 0, scroll: ScrollHandle::new(),
        });
    }

    pub(super) fn end_find(&mut self, window: &mut Window) {
        if self.finder.take().is_some() {
            window.focus(&self.focus);
        }
    }

    fn jump(&mut self, hit: Hit, window: &mut Window) {
        self.end_find(window);
        self.motion = false;
        self.page = hit.page;
        self.scroll = ScrollHandle::new();
        if let Some(index) = dashboard_rows(hit.page, []).iter().position(|row| *row == hit.row) {
            self.scroll.scroll_to_item(index);
        }
        // Resolve the enabled action now. A stepper may be at either limit
        // and the selected material may have changed since Settings opened.
        self.selected = if hit.row == BodyRow::FolderTools && self.enabled(Action::Browse) {
            Some(Action::Browse)
        } else {
            self.actions().into_iter().find(|action| hit.row.owns(*action))
        };
    }

    pub(super) fn find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.finder else { return };
        if find.input.read(cx).is_composing() { return; }
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" if !event.is_held => self.end_find(window),
            "enter" if !event.is_held => {
                if let Some(hit) = find.hits.get(find.selected).copied() {
                    self.jump(hit, window);
                }
            }
            "tab" | "down" | "up" if !find.hits.is_empty() => {
                let back = key.key == "up" || (key.key == "tab" && key.modifiers.shift);
                let n = find.hits.len();
                find.selected = (find.selected + if back { n - 1 } else { 1 }) % n;
                find.scroll.scroll_to_item(find.selected);
            }
            "tab" => {}
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_find(&mut self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let find = self.finder.as_mut().expect("find mode");
        if find.mode != t.mode {
            find.mode = t.mode;
            find.input.update(cx, |input, cx| input.set_theme(input_theme(t.mode), cx));
        }
        let header = div().flex().items_center().h(px(studio::HEADER_HEIGHT)).flex_shrink_0()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(find.input.clone()))
            .child(div().id("settings-find-cancel").cursor_pointer().rounded(px(7.))
                .px(px(10.)).py(px(8.)).text_size(px(13.)).text_color(t.text_dim)
                .hover(move |s| s.bg(t.hover).text_color(t.text))
                .active(move |s| s.bg(t.pressed)).child("Cancel")
                .on_click(cx.listener(|view, _, window, cx| {
                    view.end_find(window);
                    cx.notify();
                })));
        let mut rows = div().id("settings-matches").flex().flex_col().flex_1()
            .min_h_0().overflow_y_scroll().track_scroll(&find.scroll).pb(px(12.));
        if find.hits.is_empty() {
            rows = rows.child(div().py(px(16.)).text_color(t.text_dim)
                .child("No settings found. Try a topic like “theme” or “shortcut”."));
        }
        for (index, hit) in find.hits.iter().copied().enumerate() {
            let selected = index == find.selected;
            rows = rows.child(div().id(("settings-result", index))
                .h(px(42.)).flex().flex_shrink_0().items_center().gap(px(10.)).px(px(12.))
                .rounded(px(7.)).cursor_pointer()
                .when(selected, |r| r.bg(t.sel).text_color(t.focus))
                .when(!selected, |r| r.hover(move |s| s.bg(t.hover)))
                .active(move |s| s.bg(t.pressed))
                .child(glyph(hit.page.icon(), 15., if selected { t.focus } else { t.text_dim }))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(hit.title))
                .child(div().text_size(px(12.5)).text_color(t.text_dim).child(hit.page.label()))
                .on_click(cx.listener(move |view, e: &ClickEvent, window, cx| {
                    if e.standard_click() {
                        view.jump(hit, window);
                        cx.notify();
                    }
                })));
        }
        div().flex().flex_col().flex_1().min_h_0().min_w_0().child(header).child(rows).into_any_element()
    }
}

#[cfg(test)]
mod gpui_settings_find_tests {
    use super::*;

    #[test]
    fn all_controls_have_a_unique_destination_in_visual_order() {
        let hits = matches("  ");
        for page in Page::ALL {
            for row in dashboard_rows(page, [13, 17]) {
                let count = hits.iter().filter(|hit| hit.page == page && hit.row == row).count();
                assert_eq!(count, usize::from(!matches!(row, BodyRow::Section(_) | BodyRow::Folder(_))));
            }
        }
    }

    #[test]
    fn direct_matches_precede_aliases_and_combine_with_category() {
        assert_eq!(matches("Dock")[0].row, BodyRow::Field(Field::Dock));
        assert_eq!(matches("  HOTkey   desktop ")[0].row, BodyRow::Shortcut);
        assert_eq!(matches("add folder")[0].row, BodyRow::FolderTools);
        assert_eq!(matches("dark")[0].row, BodyRow::Field(Field::Material));
        assert_eq!(matches("live wallpaper")[0].row, BodyRow::Wallpaper);
        assert_eq!(matches("window capture")[0].row, BodyRow::Field(Field::AppBarGlass));
        assert!(matches("🦀").is_empty());
    }
}
