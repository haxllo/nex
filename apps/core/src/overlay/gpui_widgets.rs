//! Reusable GPUI primitives for the panel (#529).
//!
//! Icon slot, pill, result row and the search field. Every value comes from
//! [`Theme`]; the field is a real input: an `EntityInputHandler` element so
//! IME composition, selection and clipboard go through the platform.
//!
//! Known shortcut: text boundaries are char boundaries, not grapheme
//! clusters, so emoji sequences move per code point. Add
//! `unicode-segmentation` when that matters.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use gpui::{
    AnyElement, AnyView, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable,
    GlobalElementId, InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, PaintQuad, Pixels, Point, Render, ShapedLine, SharedString, Style, Task, TextRun,
    UTF16Selection, UnderlineStyle, Window, div, fill, point, prelude::*, px, relative, size,
};

use super::gpui_chrome::glyph;
use super::gpui_theme::{LauncherType, Theme};
use super::model::{OverlayEvent, SharedState, command_completion_suffix};

/// Clamps an index into `text` down to the nearest char boundary.
fn clamp_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Clamps a byte range to char boundaries of `text`, keeping it ordered.
/// Platform ranges (UTF-16 from the IME) can go stale between a composition
/// and the text changing under it; every slice goes through this.
fn clamp_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_boundary(text, range.start);
    let end = clamp_boundary(text, range.end).max(start);
    start..end
}

fn utf16_offset(text: &str, byte_offset: usize) -> usize {
    text[..clamp_boundary(text, byte_offset)]
        .encode_utf16()
        .count()
}

/// Fixed square slot for an app or file icon. The child is the icon itself:
/// a `gpui::Image` from the icon pipeline (#531), or a placeholder while the
/// row's icon is still loading or has none.
pub(crate) fn icon_slot(theme: &Theme, size: Pixels, child: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(size)
        .rounded(theme.r_sm)
        .bg(theme.icon_bg)
        .overflow_hidden()
        .child(child)
}

/// Small rounded label: metadata, keyboard hints, counts.
pub(crate) fn pill(theme: &Theme, label: impl Into<SharedString>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(theme.kbd_bg)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.secondary_label())
        .child(label.into())
}

struct TooltipView {
    ready: bool,
    theme: Theme,
    label: SharedString,
}

impl Render for TooltipView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if !self.ready {
            return div();
        }
        div()
            .max_w(px(288.))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(self.theme.r_sm)
            .bg(self.theme.bg_raised)
            .border_1()
            .border_color(self.theme.border_strong)
            .text_xs()
            .font_family(LauncherType::family())
            .text_color(self.theme.text)
            .child(div().truncate().child(self.label.clone()))
    }
}

/// Builds the tooltip a `Div::tooltip` call expects: `.tooltip(tooltip(theme, "Copy"))`.
pub(crate) fn tooltip(
    theme: Theme,
    label: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    move |_window, cx| {
        cx.new(|cx| {
            // GPUI already waits for hover. Give icon-only help another
            // short dwell. A dismissed view is held only by a weak handle.
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_millis(350)).await;
                let _ = view.update(cx, |view: &mut TooltipView, cx| {
                    view.ready = true;
                    cx.notify();
                });
            }).detach();
            TooltipView { ready: false, theme, label: label.clone() }
        })
        .into()
    }
}

/// The card a context menu is drawn in. Position it from the owning view with
/// `.absolute()`; this only owns the chrome.
pub(crate) fn menu_panel(theme: Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .min_w(px(180.0))
        .p(px(4.0))
        .rounded(theme.r_md)
        .bg(theme.bg_raised)
        .border_1()
        .border_color(theme.border_strong)
        .shadow_lg()
}

/// One context-menu row. `shortcut` renders as a trailing pill; `danger`
/// switches the label to the destructive color.
pub(crate) fn menu_item(
    theme: Theme,
    label: impl Into<SharedString>,
    shortcut: Option<&str>,
    danger: bool,
) -> impl IntoElement {
    let color = if danger { theme.danger } else { theme.text };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .h(px(28.0))
        .px(px(8.0))
        .rounded(theme.r_sm)
        .text_sm()
        .text_color(color)
        .hover(move |style| style.bg(theme.hover))
        .child(label.into())
        .when_some(shortcut, |element, shortcut| {
            element.child(pill(&theme, shortcut.to_string()))
        })
}

/// One launcher result row: icon, title, optional subtitle, optional trailing
/// pill. `selected` is the keyboard selection; hover is handled by the row.
pub(crate) fn result_row(
    theme: Theme,
    selected: bool,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    trailing: Option<SharedString>,
) -> impl IntoElement {
    result_row_with_icon(
        theme,
        selected,
        title,
        subtitle,
        trailing.map(|label| pill(&theme, label).into_any_element()),
        None,
        ResultRowLayout::List,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum ResultRowLayout {
    List,
    SearchList,
    SearchCalculator,
    GridDetail,
    GridCalculator,
}

impl ResultRowLayout {
    pub(super) fn height(self) -> f32 {
        match self {
            Self::List => 44.0,
            Self::GridCalculator => 64.0,
            _ => super::launcher_metrics::RESULT_ROW_HEIGHT,
        }
    }
}

fn result_row_palette(
    theme: Theme,
    selected: bool,
    layout: ResultRowLayout,
) -> (gpui::Rgba, gpui::Rgba) {
    if selected {
        (theme.sel, theme.sel_border)
    } else if matches!(layout, ResultRowLayout::List) {
        (theme.bg, theme.bg)
    } else {
        (gpui::rgba(0), gpui::rgba(0))
    }
}

/// [`result_row`] with a real icon element; the placeholder square is drawn
/// when the icon pipeline has nothing for the row.
pub(crate) fn result_row_with_icon(
    theme: Theme,
    selected: bool,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    trailing: Option<AnyElement>,
    icon: Option<AnyElement>,
    layout: ResultRowLayout,
) -> impl IntoElement {
    let search = !matches!(layout, ResultRowLayout::List);
    let list = matches!(
        layout,
        ResultRowLayout::SearchList | ResultRowLayout::SearchCalculator
    );
    let calculator = matches!(
        layout,
        ResultRowLayout::SearchCalculator | ResultRowLayout::GridCalculator
    );
    let height = layout.height();
    let (background, border) = result_row_palette(theme, selected, layout);
    let hover = theme.hover;
    let icon = icon.unwrap_or_else(|| {
        div()
            .size(px(14.0))
            .rounded(px(3.0))
            .bg(theme.text_faint)
            .into_any_element()
    });
    let icon = if search {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(24.0))
            .when(!calculator, |slot| slot.child(icon))
            .into_any_element()
    } else {
        icon_slot(&theme, px(28.0), icon).into_any_element()
    };
    div()
        .flex()
        .items_center()
        .gap_3()
        .h(px(height))
        .px(px(if search { 12.0 } else { 10.0 }))
        .rounded(theme.row_radius)
        .bg(background)
        .border_1()
        .border_color(border)
        // Search hover already changes the canonical selected index on a
        // real pointer move. A second raw hover would survive arrow keys.
        .when(!search, |row| {
            row.hover(move |style| style.bg(hover))
        })
        .child(icon)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .when(list, |text| text.gap(px(2.0)))
                .child(
                    div()
                        .text_sm()
                        .when(search, |title| {
                            title.text_size(px(
                                if matches!(layout, ResultRowLayout::GridCalculator) {
                                    21.0
                                } else if calculator {
                                    15.0
                                } else {
                                    LauncherType::ROW_TITLE_SIZE
                                },
                            ))
                        })
                        .text_color(theme.text)
                        .text_ellipsis()
                        .when(search, |title| title.truncate())
                        .when(
                            matches!(
                                layout,
                                ResultRowLayout::SearchList | ResultRowLayout::GridDetail
                            ),
                            |title| title.line_height(px(LauncherType::ROW_TITLE_LINE)),
                        )
                        .when(
                            matches!(layout, ResultRowLayout::SearchCalculator),
                            |title| title.font_weight(gpui::FontWeight::MEDIUM),
                        )
                        .child(title.into()),
                )
                .when_some(subtitle, |element, subtitle| {
                    element.child(
                        div()
                            .text_xs()
                            .when(
                                matches!(
                                    layout,
                                    ResultRowLayout::GridDetail | ResultRowLayout::GridCalculator
                                ),
                                |subtitle| subtitle.text_size(px(11.0)),
                            )
                            .when(list, |subtitle| {
                                subtitle
                                    .text_size(px(LauncherType::ROW_SUBTITLE_SIZE))
                                    .line_height(px(LauncherType::ROW_SUBTITLE_LINE))
                                    .truncate()
                            })
                            .text_color(theme.secondary_label())
                            .text_ellipsis()
                            .child(subtitle),
                    )
                }),
        )
        .when_some(trailing, |element, trailing| element.child(trailing))
}

/// The runtime reads the shared query when it accepts results. Publish
/// the text before waking the worker, just as the WebView IPC handler does.
fn publish_query_edit(state: &SharedState, events: &Sender<OverlayEvent>, query: &str) {
    {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.visible {
            return;
        }
        state.set_query(query);
    }
    let _ = events.send(OverlayEvent::QueryChanged(query.to_owned()));
}

fn publish_completion(
    state: &SharedState,
    events: &Sender<OverlayEvent>,
    query: &str,
    title: &str,
) -> Option<String> {
    // Accept and publish under one lineage check. Using the regular edit path
    // here would write the same query twice and could overwrite a host reset.
    let next = state.lock().ok()?.accept_completion(query, title)?;
    let _ = events.send(OverlayEvent::QueryChanged(next.clone()));
    Some(next)
}

/// The command marker is painted in the leading icon slot, but remains in
/// the real query. Never move a character from a live IME range into chrome.
fn command_display_start(content: &str, boxed: bool, marked: Option<&Range<usize>>) -> usize {
    usize::from(
        !boxed && marked.is_none_or(|range| range.start > 0) && content.starts_with(['@', '>']),
    )
}

fn display_index(query_index: usize, start: usize) -> usize {
    query_index.saturating_sub(start)
}

/// The panel's search field: editable text with selection, clipboard and IME
/// composition, rendered through a custom element so the platform can hand
/// text input to it.
pub(crate) struct SearchInput {
    focus_handle: FocusHandle,
    content: SharedString,
    completion: Option<String>,
    placeholder: SharedString,
    boxed: bool,
    literal_query: bool,
    motion_visible: bool,
    motion: bool,
    command_mark: bool,
    command_since: Option<Instant>,
    caret: CaretBlink,
    caret_task: Option<Task<()>>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    theme: Theme,
    last_layout: Option<ShapedLine>,
    last_display_start: usize,
    last_viewport: Option<InputViewport>,
    // Local find fields use the same Windows text editor, without access to
    // the launcher's query state or event channel.
    launcher: Option<(Arc<SharedState>, Sender<OverlayEvent>)>,
}

impl SearchInput {
    pub(crate) fn new(
        theme: Theme,
        placeholder: &str,
        state: Arc<SharedState>,
        events: Sender<OverlayEvent>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self { launcher: Some((state, events)), boxed: false, ..Self::local(theme, placeholder, cx) }
    }

    pub(crate) fn local(theme: Theme, placeholder: &str, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: SharedString::default(),
            completion: None,
            placeholder: placeholder.to_string().into(),
            boxed: true,
            literal_query: false,
            motion_visible: false,
            motion: false,
            command_mark: false,
            command_since: None,
            caret: CaretBlink::new(),
            caret_task: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            theme,
            last_layout: None,
            last_display_start: 0,
            last_viewport: None,
            launcher: None,
        }
    }

    fn emit_query(&self) {
        if let Some((state, events)) = &self.launcher {
            publish_query_edit(state, events, &self.content);
        }
    }

    /// Applies host text and its matching hint without overwriting live IME text.
    pub(crate) fn sync_host_content(
        &mut self,
        text: &str,
        completion: Option<String>,
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        if visible != self.motion_visible {
            self.motion_visible = visible;
            self.motion = visible && super::platform::animations_enabled();
            self.command_since = None;
            self.reset_caret();
        }
        if visible && self.is_composing() {
            return;
        }
        if self.marked_range.is_some() || self.content.as_ref() != text {
            self.content = text.to_string().into();
            self.marked_range = None;
            self.selection_reversed = false;
            let end = self.content.len();
            self.selected_range = end..end;
            self.reset_caret();
            cx.notify();
        }
        if self.completion != completion {
            self.completion = completion;
            cx.notify();
        }
    }

    pub(super) fn allows_motion(&self) -> bool {
        self.motion
    }

    fn reset_caret(&mut self) {
        self.caret.reset();
        self.caret_task = None;
    }

    fn can_complete(&self, window: &Window) -> bool {
        !self.boxed
            && !self.is_composing()
            && self.focus_handle.is_focused(window)
            && self.selected_range == (self.content.len()..self.content.len())
    }

    fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_complete(window) {
            return;
        }
        let Some(title) = self.completion.as_deref() else {
            return;
        };
        let Some((state, events)) = &self.launcher else { return };
        let Some(next) = publish_completion(state, events, &self.content, title) else {
            return;
        };
        let end = next.len();
        self.content = next.into();
        self.completion = None;
        self.move_to(end, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(crate) fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub(super) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// Dedicated views retain their original boxed field.
    pub(crate) fn set_boxed(&mut self, boxed: bool, cx: &mut Context<Self>) {
        if self.boxed != boxed {
            self.boxed = boxed;
            cx.notify();
        }
    }

    /// Host-driven placeholder for the active search mode.
    pub(crate) fn set_placeholder(&mut self, text: SharedString, cx: &mut Context<Self>) {
        if self.placeholder != text {
            self.placeholder = text;
            cx.notify();
        }
    }

    /// Clears the field (Escape / a host-side reset).
    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.content = SharedString::default();
        self.completion = None;
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.reset_caret();
        cx.notify();
    }

    /// Current query text.
    pub(crate) fn content(&self) -> &SharedString {
        &self.content
    }

    pub(crate) fn set_literal_query(&mut self, literal: bool, cx: &mut Context<Self>) {
        if self.literal_query != literal {
            self.literal_query = literal;
            cx.notify();
        }
    }

    fn display_start(&self) -> usize {
        if self.literal_query { return 0; }
        command_display_start(&self.content, self.boxed, self.marked_range.as_ref())
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        utf16_offset(&self.content, offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .char_indices()
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .char_indices()
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.reset_caret();
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.reset_caret();
        cx.notify();
    }

    fn left(&mut self, shift: bool, cx: &mut Context<Self>) {
        let start = self.display_start();
        let offset = self.previous_boundary(self.cursor_offset()).max(start);
        if shift {
            self.select_to(offset, cx);
        } else if !self.selected_range.is_empty() {
            self.move_to(self.selected_range.start.max(start), cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn right(&mut self, shift: bool, cx: &mut Context<Self>) {
        let offset = self.next_boundary(self.cursor_offset());
        if shift {
            self.select_to(offset, cx);
        } else if !self.selected_range.is_empty() {
            self.move_to(self.selected_range.end, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.reset_caret();
        cx.notify();
    }

    fn backspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let previous = self.previous_boundary(self.cursor_offset());
            self.select_to(previous, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            self.select_to(next, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let range = clamp_range(&self.content, self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
        }
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = clamp_range(&self.content, self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A mouse click in the editor should recover logical search focus
        // even if another control previously owned it.
        window.focus(&self.focus_handle);
        self.reset_caret();
        cx.notify();
        let (Some(viewport), Some(layout)) = (self.last_viewport, self.last_layout.as_ref()) else {
            return;
        };
        if let Some(x) = viewport.line_x_at(event.position) {
            // A click beyond the visible text should still place the caret
            // at the end, not leave it at an unrelated previous position.
            let index = clamp_boundary(
                &self.content,
                self.last_display_start + layout.closest_index_for_x(x),
            );
            self.move_to(index, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        let command = modifiers.control || modifiers.platform;
        match key {
            "tab" if !modifiers.modified() => self.accept_completion(window, cx),
            "backspace" => self.backspace(window, cx),
            "delete" => self.delete(window, cx),
            "left" => self.left(modifiers.shift, cx),
            "right" => self.right(modifiers.shift, cx),
            "home" => self.move_to(self.display_start(), cx),
            "end" => self.move_to(self.content.len(), cx),
            "a" if command => self.select_all(cx),
            "v" if command => self.paste(window, cx),
            "c" if command => self.copy(cx),
            "x" if command => self.cut(window, cx),
            _ => {}
        }
    }
}

impl Focusable for SearchInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SearchInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let blinking = self.focus_handle.is_focused(window) && self.motion && !self.is_composing();
        if blinking {
            if !self.caret.scheduled {
                self.caret.scheduled = true;
                self.caret_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CARET_BLINK_HALF).await;
                    let _ = this.update(cx, |input, cx| {
                        input.caret.toggle();
                        cx.notify();
                    });
                }));
            }
        } else {
            self.reset_caret();
        }
        let border = if self.focus_handle.is_focused(window) {
            self.theme.search_focus_border()
        } else {
            self.theme.border
        };
        let field = div()
            .flex()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .when(self.boxed, |field| {
                field
                    .h(px(36.0))
                    .px(px(10.0))
                    .rounded(self.theme.r_md)
                    .bg(self.theme.bg)
                    .border_1()
                    .border_color(border)
                    .text_sm()
            })
            .when(!self.boxed, |field| {
                field
                    .h_full()
                    .text_size(px(LauncherType::QUERY_SIZE))
                    .line_height(px(LauncherType::QUERY_LINE))
            })
            .key_context("SearchInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .text_color(self.theme.text)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(SearchInputElement { input: cx.entity() });
        if self.boxed {
            return field;
        }

        let command = self.display_start() > 0;
        if command != self.command_mark {
            self.command_mark = command;
            self.command_since = self.motion.then(Instant::now);
        }
        let mut mix = if command { 1.0 } else { 0.0 };
        if let Some(since) = self.command_since {
            let elapsed = since.elapsed();
            if elapsed < Duration::from_millis(100) {
                let t = elapsed.as_secs_f32() * 10.0;
                let fade = 1.0 - (1.0 - t).powi(2);
                mix = if command { fade } else { 1.0 - fade };
                window.request_animation_frame();
            } else {
                self.command_since = None;
            }
        }
        let mark = |asset, opacity| {
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .size_full()
                .opacity(opacity)
                .child(glyph(asset, 20.0, self.theme.text_faint))
        };
        let icon = div()
            .relative()
            .size(px(20.0))
            .flex_shrink_0()
            .when(mix < 1.0, |slot| slot.child(mark("search.svg", 1.0 - mix)))
            .when(mix > 0.0, |slot| slot.child(mark("search-command.svg", mix)));
        div()
            .flex()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .h_full()
            .gap(px(12.0))
            .child(icon)
            .child(div().flex_1().min_w(px(0.0)).h_full().child(field))
    }
}

struct SearchInputElement {
    input: Entity<SearchInput>,
}

impl IntoElement for SearchInputElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

const CARET_WIDTH: Pixels = px(2.0);
const CARET_ALPHA: f32 = 0.8;
const CARET_BLINK_HALF: Duration = Duration::from_millis(530);

#[derive(Clone, Copy, Debug)]
struct CaretBlink {
    visible: bool,
    scheduled: bool,
}

impl CaretBlink {
    fn new() -> Self {
        Self {
            visible: true,
            scheduled: false,
        }
    }

    fn reset(&mut self) {
        self.visible = true;
        self.scheduled = false;
    }

    fn toggle(&mut self) {
        self.visible = !self.visible;
        self.scheduled = false;
    }
}

#[derive(Clone, Copy)]
struct InputViewport {
    bounds: Bounds<Pixels>,
    scroll_x: Pixels,
}

impl InputViewport {
    fn following_caret(
        bounds: Bounds<Pixels>,
        line_width: Pixels,
        caret_x: Pixels,
        previous_scroll: Pixels,
    ) -> Self {
        // Reserve the caret's width so it remains fully inside the field,
        // including at End. The scroll cannot overshoot shortened text.
        let visible = (bounds.size.width - CARET_WIDTH).max(px(0.0));
        let max_scroll = (line_width - visible).max(px(0.0));
        let scroll_x = previous_scroll
            .max(caret_x - visible)
            .min(caret_x)
            .clamp(px(0.0), max_scroll);
        Self { bounds, scroll_x }
    }

    fn line_x_at(self, position: Point<Pixels>) -> Option<Pixels> {
        // Bounds::localize already subtracts the screen-space origin.
        Some(self.bounds.localize(&position)?.x + self.scroll_x)
    }

    fn screen_x(self, line_x: Pixels) -> Pixels {
        self.bounds.left() + line_x - self.scroll_x
    }
}

struct PrepaintState {
    viewport: InputViewport,
    display_start: usize,
    line: Option<ShapedLine>,
    ghost: Option<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for SearchInputElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.min_size.width = px(0.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let marked_range = input.marked_range.clone();
        let cursor = input.cursor_offset();
        let theme = input.theme;
        let style = window.text_style();

        let display_start = input.display_start();
        let suffix = input
            .completion
            .as_deref()
            .filter(|_| input.can_complete(window))
            .and_then(|title| command_completion_suffix(&content, title));
        let is_placeholder = display_start == content.len() && suffix.is_none();
        let (display_text, text_color) = if is_placeholder {
            let placeholder = if display_start == 0 {
                input.placeholder.clone()
            } else {
                "Type a command…".into()
            };
            (placeholder, theme.text_faint)
        } else if display_start == 0 {
            (content.clone(), theme.text)
        } else {
            (content[display_start..].to_string().into(), theme.text)
        };
        // IME, clipboard, and selection offsets belong to the real query.
        // Translate into the shaped body only for painting and hit testing.
        let range_to_display = |range: Range<usize>| {
            clamp_range(
                &display_text,
                display_index(range.start, display_start)..display_index(range.end, display_start),
            )
        };
        let selected_range = range_to_display(selected_range);
        let marked_range = marked_range
            .map(range_to_display)
            .filter(|range| !range.is_empty());
        let cursor = clamp_boundary(&display_text, display_index(cursor, display_start));

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);
        let cursor_x = line.x_for_index(cursor);
        // Shape the ghost separately. It shares the baseline/scroll but
        // cannot change the editable line's hit tests, IME or caret geometry.
        let ghost = suffix.map(|suffix| {
            let run = TextRun {
                len: suffix.len(),
                font: style.font(),
                color: theme.text_faint.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let ghost = window.text_system().shape_line(
                suffix.to_string().into(),
                font_size,
                &[run],
                None,
            );
            // GPUI centers each shaped line by its own font metrics.
            // Cancel that difference if the suffix uses a fallback font.
            let dy = (line.ascent - line.descent - ghost.ascent + ghost.descent) / 2.0;
            (point(line.x_for_index(content.len() - display_start), dy), ghost)
        });
        let viewport = if is_placeholder {
            // Keep the start of the placeholder visible regardless of its
            // length; placeholder glyphs are not part of the editable text.
            InputViewport {
                bounds,
                scroll_x: px(0.0),
            }
        } else {
            InputViewport::following_caret(
                bounds,
                line.width,
                cursor_x,
                input.last_viewport.map_or(px(0.0), |last| last.scroll_x),
            )
        };

        let (selection, cursor) = if selected_range.is_empty() {
            let mut caret_color = theme.accent;
            caret_color.a *= CARET_ALPHA;
            (
                None,
                Some(
                    fill(
                        Bounds::new(
                            point(
                                viewport.screen_x(cursor_x),
                                bounds.top() + px(if input.boxed { 1.0 } else { 3.0 }),
                            ),
                            size(
                                CARET_WIDTH,
                                (bounds.size.height - px(if input.boxed { 2.0 } else { 6.0 }))
                                    .max(px(1.0)),
                            ),
                        ),
                        caret_color,
                    )
                    .corner_radii(px(1.0)),
                ),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            viewport.screen_x(line.x_for_index(selected_range.start)),
                            bounds.top(),
                        ),
                        point(
                            viewport.screen_x(line.x_for_index(selected_range.end)),
                            bounds.bottom(),
                        ),
                    ),
                    theme.text_select,
                )),
                None,
            )
        };

        PrepaintState {
            viewport,
            display_start,
            line: Some(line),
            ghost,
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, caret_visible) = {
            let input = self.input.read(cx);
            (input.focus_handle.clone(), input.caret.visible)
        };
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let line = prepaint.line.take().expect("prepainted line");
        let viewport = prepaint.viewport;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection);
            }
            line.paint(
                point(viewport.screen_x(px(0.0)), bounds.top()),
                window.line_height(),
                window,
                cx,
            )
            .expect("paint search input line");
            if let Some((offset, ghost)) = prepaint.ghost.take() {
                ghost
                    .paint(
                        point(viewport.screen_x(offset.x), bounds.top() + offset.y),
                        window.line_height(),
                        window,
                        cx,
                    )
                    .expect("paint search input completion");
            }
            if focus_handle.is_focused(window)
                && caret_visible
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_display_start = prepaint.display_start;
            input.last_viewport = Some(viewport);
        });
    }
}

impl EntityInputHandler for SearchInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = clamp_range(&self.content, self.range_from_utf16(&range_utf16));
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        self.completion = None;
        self.reset_caret();
        // Composition finished: now the text is worth searching for.
        self.emit_query();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = clamp_range(
            &self.content,
            range_utf16
                .as_ref()
                .map(|range_utf16| self.range_from_utf16(range_utf16))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        self.completion = None;
        self.reset_caret();
        self.emit_query();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = clamp_range(
            &self.content,
            range_utf16
                .as_ref()
                .map(|range_utf16| self.range_from_utf16(range_utf16))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(range.start..range.start + new_text.len());
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new_range| new_range.start + range.start..new_range.end + range.start)
            .map(|range| clamp_range(&self.content, range))
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.reset_caret();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let viewport = InputViewport {
            bounds,
            ..self.last_viewport?
        };
        let range = clamp_range(&self.content, self.range_from_utf16(&range_utf16));
        let screen_x = |index| {
            viewport
                .screen_x(last_layout.x_for_index(display_index(index, self.last_display_start)))
                .clamp(bounds.left(), bounds.right())
        };
        let start = screen_x(range.start);
        let end = screen_x(range.end);
        Some(Bounds::from_corners(
            point(start.min(end), bounds.top()),
            point(start.max(end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let x = self.last_viewport?.line_x_at(point)?;
        if self.content.len() == self.last_display_start {
            return Some(self.offset_to_utf16(self.last_display_start));
        }
        let utf8_index = self.last_layout.as_ref()?.index_for_x(x)?;
        Some(self.offset_to_utf16(self.last_display_start + utf8_index))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gpui_list_uses_a_flat_surface_in_both_themes_without_changing_legacy_rows() {
        use super::{ResultRowLayout, Theme, result_row_palette};
        use crate::overlay::gpui_theme::ThemeMode;
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::for_mode(mode);
            assert_eq!(
                result_row_palette(theme, false, ResultRowLayout::SearchList),
                (gpui::rgba(0), gpui::rgba(0))
            );
            assert_eq!(
                result_row_palette(theme, true, ResultRowLayout::SearchList),
                (theme.sel, theme.sel_border)
            );
            assert_eq!(
                result_row_palette(theme, false, ResultRowLayout::List),
                (theme.bg, theme.bg)
            );
        }
    }

    use super::*;
    use crate::overlay::model::ShimState;

    #[test]
    fn gpui_first_edit_reaches_shared_query_before_search_event() {
        let state = SharedState::new(
            ShimState {
                visible: true,
                ..ShimState::default()
            }
            .into(),
        );
        let (events, received) = crossbeam_channel::unbounded();

        publish_query_edit(&state, &events, "notepad");
        assert_eq!(
            received.try_recv().unwrap(),
            OverlayEvent::QueryChanged("notepad".into())
        );
        assert_eq!(state.lock().unwrap().query, "notepad");

        publish_query_edit(&state, &events, "");
        assert_eq!(
            received.try_recv().unwrap(),
            OverlayEvent::QueryChanged(String::new())
        );
        assert!(state.lock().unwrap().query.is_empty());
    }

    #[test]
    fn gpui_command_marker_is_chrome_only_and_leaves_utf8_input_offsets_intact() {
        assert_eq!(command_display_start("@Ré", false, None), 1);
        assert_eq!(command_display_start(">Ré", false, Some(&(1..4))), 1);
        assert_eq!(command_display_start("@Ré", false, Some(&(0..1))), 0);
        assert_eq!(command_display_start("@Ré", true, None), 0);
        assert_eq!(command_display_start("smtp@example", false, None), 0);
        let query = "@日本語";
        let start = command_display_start(query, false, None);
        assert_eq!(&query[start..], "日本語");
        assert_eq!(display_index(0, start), 0);
        assert_eq!(display_index(query.len(), start), "日本語".len());
        let (a, b) = (display_index(1, start), display_index(4, start));
        assert_eq!(&query[start..][a..b], "日");
    }

    #[test]
    fn gpui_tab_completion_publishes_exactly_one_query_edit() {
        let mut snapshot = ShimState::default();
        snapshot.visible = true;
        let revision = snapshot.set_query(">Ré");
        assert!(snapshot.set_completion_for(revision, Some("Réglages")));
        let state = SharedState::new(snapshot.into());
        let (events, received) = crossbeam_channel::unbounded();

        assert_eq!(publish_completion(&state, &events, ">R", "Réglages"), None);
        assert!(received.is_empty());
        assert_eq!(
            publish_completion(&state, &events, ">Ré", "Réglages").as_deref(),
            Some(">Réglages")
        );
        assert_eq!(state.lock().unwrap().query, ">Réglages");
        assert_eq!(
            received.try_recv().unwrap(),
            OverlayEvent::QueryChanged(">Réglages".into())
        );
        assert_eq!(
            publish_completion(&state, &events, ">Réglages", "Réglages"),
            None
        );
        assert!(received.is_empty());
    }

    #[test]
    fn gpui_hidden_edit_cannot_replace_reset_query() {
        let state = SharedState::new(ShimState::default().into());
        let (events, received) = crossbeam_channel::unbounded();

        publish_query_edit(&state, &events, "stale");
        assert_eq!(
            received.try_recv(),
            Err(crossbeam_channel::TryRecvError::Empty)
        );
        assert!(state.lock().unwrap().query.is_empty());
    }

    #[test]
    fn gpui_input_point_uses_local_x_and_horizontal_scroll() {
        let bounds = Bounds::new(point(px(123.0), px(30.0)), size(px(80.0), px(20.0)));
        let viewport = InputViewport::following_caret(bounds, px(150.0), px(110.0), px(0.0));
        assert_eq!(viewport.scroll_x, px(32.0));
        assert_eq!(
            viewport.line_x_at(point(px(135.0), px(35.0))),
            Some(px(44.0))
        );
        assert_eq!(
            viewport.line_x_at(point(px(170.0), px(35.0))),
            Some(px(79.0))
        );
        assert_eq!(viewport.screen_x(px(79.0)), px(170.0));
        assert_eq!(viewport.line_x_at(point(px(204.0), px(35.0))), None);
        assert_eq!(viewport.line_x_at(point(px(135.0), px(51.0))), None);
    }

    #[test]
    fn gpui_caret_blink_toggles_and_resets_visible_phase() {
        let mut caret = CaretBlink::new();
        assert!(caret.visible && !caret.scheduled);
        caret.scheduled = true;
        caret.toggle();
        assert!(!caret.visible && !caret.scheduled);
        caret.toggle();
        assert!(caret.visible && !caret.scheduled);
        caret.scheduled = true;
        caret.toggle();
        assert!(!caret.visible);
        caret.reset();
        assert!(caret.visible && !caret.scheduled);
        assert!((0.5..1.0).contains(&CARET_ALPHA));
    }

    #[test]
    fn gpui_input_scroll_follows_caret_and_clamps_after_shortening() {
        let bounds = Bounds::new(point(px(10.0), px(0.0)), size(px(80.0), px(20.0)));
        let end = InputViewport::following_caret(bounds, px(200.0), px(200.0), px(0.0));
        assert_eq!(end.scroll_x, px(122.0));
        assert_eq!(end.screen_x(px(200.0)) + CARET_WIDTH, bounds.right());
        let home = InputViewport::following_caret(bounds, px(200.0), px(0.0), end.scroll_x);
        assert_eq!(home.scroll_x, px(0.0));
        let short = InputViewport::following_caret(bounds, px(20.0), px(20.0), end.scroll_x);
        assert_eq!(short.scroll_x, px(0.0));
        let held = InputViewport::following_caret(bounds, px(200.0), px(90.0), px(50.0));
        assert_eq!(held.scroll_x, px(50.0));
        let left = InputViewport::following_caret(bounds, px(200.0), px(30.0), held.scroll_x);
        assert_eq!(left.scroll_x, px(30.0));
    }

    #[test]
    fn gpui_input_ime_offsets_count_utf16_units_not_utf8_bytes() {
        let text = "a😀é";
        assert_eq!(utf16_offset(text, 1), 1);
        assert_eq!(utf16_offset(text, 3), 1); // inside the emoji's UTF-8 bytes
        assert_eq!(utf16_offset(text, 5), 3); // past the UTF-16 surrogate pair
        assert_eq!(utf16_offset(text, text.len()), 4);
    }

    #[test]
    fn clamp_range_stays_on_char_boundaries() {
        // é is two bytes: byte 1 is inside it.
        let text = "éa";
        assert_eq!(clamp_boundary(text, 1), 0);
        assert_eq!(clamp_boundary(text, 2), 2);
        assert_eq!(clamp_range(text, 1..3), 0..3);
        // Past the end is pulled back, and an inverted range is ordered.
        assert_eq!(clamp_range(text, 0..10), 0..3);
        assert_eq!(clamp_range(text, 2..1), 2..2);
    }
}
