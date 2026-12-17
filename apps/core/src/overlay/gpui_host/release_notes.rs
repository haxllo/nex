//! Native What's New. The host owns the pending/seen version and release URL.
//! The page never opens itself and has no network or filesystem dependencies.
use super::*;
use base64::Engine as _;
use gpui::{FontWeight, HighlightStyle, ScrollHandle, StyledText};
mod document;
mod scroll;
mod state;
use document::{Block, Document, Line, Mark};
use state::{FOOTER, FRAME, Reader};

pub(super) struct Page {
    reader: Reader,
    scroll: ScrollHandle,
    grab: Rc<Cell<Option<f32>>>,
    expanded: HashSet<usize>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            reader: Reader::default(),
            scroll: ScrollHandle::new(),
            grab: Default::default(),
            expanded: HashSet::new(),
        }
    }
}

fn notes() -> &'static Document {
    static NOTES: OnceLock<Document> = OnceLock::new();
    NOTES.get_or_init(|| Document::parse(&crate::whats_new::notes_markdown()))
}

fn hero() -> Option<Arc<gpui::Image>> {
    static HERO: OnceLock<Option<Arc<gpui::Image>>> = OnceLock::new();
    HERO.get_or_init(|| {
        let uri = crate::whats_new::hero_uri().strip_prefix("data:image/webp;base64,")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(uri).ok()?;
        Some(Arc::new(gpui::Image::from_bytes(ImageFormat::Webp, bytes)))
    })
    .clone()
}

fn rich(line: &Line, theme: Theme) -> StyledText {
    StyledText::new(line.text.clone()).with_highlights(line.marks.iter().map(|(range, kind)| {
        let mut style = HighlightStyle::default();
        match kind {
            Mark::Strong => {
                style.font_weight = Some(FontWeight::SEMIBOLD);
                style.color = Some(theme.text.into());
            }
            Mark::Code => {
                style.background_color = Some(theme.hover.into());
            }
            Mark::Link => {
                style.color = Some(theme.accent.into());
                style.underline = Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                });
            }
        }
        (range.clone(), style)
    }))
}

fn blocks(body: &[Block], theme: Theme, drawer: bool) -> impl Iterator<Item = AnyElement> + '_ {
    body.iter().map(move |block| match block {
        Block::Copy(line) => div()
            .text_color(theme.text_dim)
            .when_some(theme.label_plate, |s, c| s.rounded(theme.r_sm).bg(c))
            .child(rich(line, theme))
            .into_any_element(),
        Block::Subhead(line) => div()
            .font_weight(FontWeight::SEMIBOLD)
            .when_some(theme.label_plate, |s, c| s.rounded(theme.r_sm).bg(c))
            .child(rich(line, theme))
            .into_any_element(),
        Block::Bullet(line) => div()
            .flex()
            .gap(px(9.))
            .child(
                div().w(px(8.)).flex_shrink_0().child(
                    div()
                        .mt(px(if drawer { 9. } else { 8. }))
                        .size(px(if drawer { 4. } else { 5. }))
                        .rounded_full()
                        .bg(if drawer {
                            theme.text_faint
                        } else {
                            theme.accent
                        }),
                ),
            )
            .child(div().min_w(px(0.)).flex_1()
                .when_some(theme.label_plate, |s, c| s.rounded(theme.r_sm).bg(c))
                .child(rich(line, theme)))
            .into_any_element(),
    })
}

impl PanelSpike {
    pub(super) fn notes_change(&self, state: &ShimState) -> Option<Option<String>> {
        (state.whats_new_pending != self.notes.reader.pending)
            .then(|| state.whats_new_pending.clone())
    }

    pub(super) fn sync_notes(
        &mut self,
        visible: bool,
        change: Option<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(new) = change {
            self.notes.reader.pending = new;
            self.close_notes(cx);
            cx.notify();
        }
        if !visible && self.notes.reader.session.is_some() {
            self.close_notes(cx);
        }
    }
    pub(super) fn close_notes(&mut self, cx: &mut Context<Self>) {
        if self.notes.reader.session.is_none() {
            return;
        }
        if let Some(version) = self.notes.reader.close() {
            let _ = self.events.send(OverlayEvent::GpuiWhatsNewSeen(version));
        }
        cx.notify();
    }
    pub(super) fn notes_height_dip(&self) -> Option<f64> {
        self.notes.reader.height()
    }
    pub(super) fn notes_open(&self) -> bool {
        self.notes.reader.session.is_some()
    }
    pub(super) fn notes_offered(&self) -> bool {
        self.notes.reader.offer().is_some()
    }

    pub(super) fn render_notes_pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        div()
            .id("gpui-release-notes-pill")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .pl(px(8.))
            .pr(px(10.))
            .rounded(t.r_md)
            .bg(t.label_plate.unwrap_or(t.kbd_bg))
            .border_1()
            .border_color(t.border)
            .hover(move |s| s.bg(t.control_hover(t.sel)))
            .cursor_pointer()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(glyph("release-notes.svg", 14., t.accent))
            .child("What's new")
            .tooltip(tooltip(t, "See what's new"))
            .on_click(cx.listener(|this, _, window, cx| {
                let allowed = this
                    .state
                    .lock()
                    .is_ok_and(|s| s.visible && s.whats_new_pending == this.notes.reader.pending);
                if allowed && this.notes.reader.open() {
                    this.notes.expanded.clear();
                    this.notes.scroll = ScrollHandle::new();
                    this.notes.grab = Default::default();
                    // The reader replaces the result surface; don't restore a
                    // stale context menu when the user returns to search.
                    this.result_menu = None;
                    window.focus(&this.search.read(cx).focus_handle(cx));
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn notes_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.control || k.modifiers.platform || k.modifiers.alt {
            return;
        }
        match k.key.as_str() {
            "escape" | "tab" => {
                if !e.is_held {
                    // Don't let autorepeat reach search or the player on return.
                    self.consumed_surface_key =
                        Some(if k.key == "escape" { "escape" } else { "tab" });
                    self.close_notes(cx);
                }
            }
            "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                let scroll = &self.notes.scroll;
                let mut offset = scroll.offset();
                let max = f32::from(scroll.max_offset().height);
                let step = f32::from(window.viewport_size().height) - FOOTER - FRAME;
                let y = f32::from(offset.y);
                offset.y = px(match k.key.as_str() {
                    "up" => y + 32.,
                    "down" => y - 32.,
                    "pageup" => y + step,
                    "pagedown" => y - step,
                    "home" => 0.,
                    _ => -max,
                }
                .clamp(-max, 0.));
                scroll.set_offset(offset);
                cx.notify();
            }
            // Keep the real platform editor focused: don't reconstruct text
            // from virtual keys or send a duplicate query on input/IME.
            _ if k
                .key_char
                .as_ref()
                .is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control)) =>
            {
                self.close_notes(cx);
                return;
            }
            _ => {}
        }
        // Hidden results cannot receive Enter or apply a command completion.
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn render_notes(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let session = self.notes.reader.session.as_ref().expect("dedicated view");
        let doc = notes();
        let heading = div()
            .flex()
            .items_baseline()
            .when_some(t.label_plate, |s, c| s.rounded(t.r_sm).bg(c))
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.))
                    .line_height(px(24.))
                    .when_some(doc.title.as_ref(), |d, l| d.child(rich(l, t))),
            )
            .child(
                div()
                    .id("notes-version")
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(t.text_faint)
                    .rounded(px(6.))
                    .px(px(4.))
                    .py(px(2.))
                    .hover(move |s| s.bg(t.hover).text_color(t.text_dim))
                    .tooltip(tooltip(t, "Open the release page"))
                    .on_click(cx.listener(|this, _, _, _| {
                        if this.notes_open() {
                            let _ = this.events.send(OverlayEvent::WhatsNewRelease);
                        }
                    }))
                    .child(format!("v{}", session.version)),
            );
        let banner_height = ((f32::from(window.viewport_size().width) - 40.) * 4. / 13.)
            .min(180.)
            .max(1.);
        let items = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(14.))
            .line_height(px(20.))
            .child(heading)
            .when_some(hero(), |d, image| {
                d.child(
                    img(ImageSource::Image(image))
                        .w_full()
                        .h(px(banner_height))
                        .object_fit(gpui::ObjectFit::Cover)
                        .rounded(px(12.))
                        .border_1()
                        .border_color(t.border),
                )
            })
            .children(blocks(&doc.intro, t, false))
            .children(doc.drawers.iter().enumerate().map(|(i, (name, body))| {
                let open = self.notes.expanded.contains(&i);
                div()
                    .border_t_1()
                    .border_color(t.divider)
                    .pt(px(2.))
                    .child(
                        div()
                            .id(("notes-drawer", i))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .py(px(9.))
                            .px(px(2.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.5))
                            .line_height(px(19.375))
                            .child(glyph(
                                if open {
                                    "release-down.svg"
                                } else {
                                    "pin-next.svg"
                                },
                                12.,
                                t.text_faint,
                            ))
                            .child(div().when_some(t.label_plate, |s, c| s.rounded(t.r_sm).bg(c))
                                .child(rich(name, t)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.notes.expanded.remove(&i) {
                                    this.notes.expanded.insert(i);
                                }
                                cx.notify();
                            })),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(10.))
                                .pt(px(2.))
                                .pl(px(20.))
                                .pr(px(2.))
                                .pb(px(12.))
                                .children(blocks(body, t, true)),
                        )
                    })
            }));
        let tips = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .mt(px(2.))
            .py(px(12.))
            .px(px(13.))
            .rounded(px(10.))
            .bg(t.label_plate.unwrap_or(t.hover))
            .border_1()
            .border_color(t.border)
            .text_size(px(11.5))
            .line_height(px(17.25))
            .text_color(t.text_dim)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child("Good to know"),
            )
            .children(
                [
                    ("Tab", "opens the media view while music plays"),
                    ("@", "enters command mode"),
                    ("↑ ↓", "move through results"),
                    ("Enter", "launches the selected item"),
                    ("Esc", "closes the overlay"),
                ]
                .into_iter()
                .map(|(key, note)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(div().px(px(5.)).rounded(px(4.)).bg(t.hover).child(key))
                        .child(note)
                }),
            );
        let painted = session.painted.clone();
        let measured_height = session.height.clone();
        let state = self.state.clone();
        self.panel_root()
            .relative()
            .flex()
            .flex_col()
            .text_color(t.text)
            .font_family(LauncherType::family())
            .capture_key_down(cx.listener(Self::notes_key))
            .child(
                div()
                    .absolute()
                    .size(px(1.))
                    .opacity(0.)
                    .overflow_hidden()
                    .child(self.search.clone()),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .size_full()
                            .on_children_prepainted(move |bounds, _, _| {
                                if let Some(inner) = bounds.first() {
                                    let desired =
                                        Reader::measured_height(f32::from(inner.size.height));
                                    if measured_height.replace(desired) != desired && only_mode() {
                                        // Posts a coalesced relayout: do not call SetWindowPos
                                        // while GPUI is painting. Compare reads the cell on its tick.
                                        owned_window::request_height(f64::from(desired));
                                    }
                                }
                            })
                            .id("notes-scroll")
                            .overflow_y_scroll()
                            .track_scroll(&self.notes.scroll)
                            .child(
                                div()
                                    .w_full()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(14.))
                                    .pt(px(14.))
                                    .px(px(20.))
                                    .pb(px(16.))
                                    .child(items)
                                    .child(tips),
                            ),
                    )
                    .child(scroll::rail(
                        self.notes.scroll.clone(),
                        self.notes.grab.clone(),
                        t.scrollbar_thumb,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .px(px(16.))
                    .pt(px(8.))
                    .pb(px(10.))
                    .border_t_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .id("notes-dismiss")
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .min_w(px(72.))
                            .h(px(28.))
                            .px(px(14.))
                            .rounded(t.r_md)
                            .bg(t.accent)
                            .text_color(t.accent_fg)
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .hover(|s| s.opacity(0.88))
                            .active(|s| s.opacity(0.76))
                            .child("Got it")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_notes(cx);
                                window.focus(&this.search.read(cx).focus_handle(cx));
                            })),
                    ),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, _, _| {
                        // A compact (one-row) frame is not proof that the notes made
                        // it to screen. Do not consume the offer during expansion.
                        if !painted.get()
                            && f32::from(bounds.size.height) > SEARCH_HEIGHT + 1.
                            && state.lock().is_ok_and(|s| s.visible)
                            && unsafe {
                                IsWindowVisible(SPIKE_HWND.load(Ordering::SeqCst) as _) != 0
                            }
                        {
                            painted.set(true);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }
}
