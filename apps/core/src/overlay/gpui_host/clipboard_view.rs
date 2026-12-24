//! Clipboard presentation only: the runtime still owns history, selection,
//! copying, query changes and dismissals. A full image is read only on request.
use super::*;
use crate::{clipboard_history::PreviewSource, overlay::model::TileSize};
use gpui::{Animation, AnimationExt, ClickEvent, MouseButton, ObjectFit, RenderImage};
mod layout;
mod thumbnail;
use layout::{COLS, GAP, Layout};

const TOOLBAR_HEIGHT: f32 = 44.;
const CONTENT_INSET: f32 = 12.;
const GRID_TOP_INSET: f32 = 8.;
const GRID_BOTTOM_INSET: f32 = 8.;

#[derive(Clone, PartialEq, Eq)]
struct Lease {
    show: u64,
    revision: u64,
    index: usize,
    query: Arc<str>,
}

impl Lease {
    fn source(&self, state: &ShimState) -> Option<PreviewSource> {
        if !state.clipboard_is_current(self.show, self.revision, &self.query) {
            return None;
        }
        let row = state.rows.get(self.index)?;
        (row.role == OverlayRowRole::ClipboardHistory)
            .then(|| row.clipboard_preview.clone())
            .flatten()
    }
}

enum ImageState {
    Waiting,
    Ready(Arc<RenderImage>),
    Unavailable,
}
pub(super) struct Page {
    show: u64,
    revision: Option<u64>,
    layout: Layout,
    scroll: ListState,
    bar: Entity<ResultsScrollbar>,
    preview: Option<(Lease, ImageState)>,
    loading: bool,
    crops: thumbnail::Crops,
}
impl Page {
    pub fn new(cx: &mut Context<PanelSpike>) -> Self {
        let scroll = ListState::new(0, ListAlignment::Top, px(100.));
        let bar = cx.new(|_| ResultsScrollbar::new(scroll.clone()));
        cx.observe(&bar, |_, _, cx| cx.notify()).detach();
        Self {
            layout: Layout::default(),
            revision: None,
            show: 0,
            bar,
            scroll,
            preview: None,
            loading: false,
            crops: thumbnail::Crops::default(),
        }
    }

    pub fn height(&self) -> Option<f64> {
        self.revision?;
        // Search + toolbar + padding. The owner applies the monitor's actual work-area cap.
        Some(if self.preview.is_some() {
            520.
        } else {
            let chrome = SEARCH_HEIGHT + TOOLBAR_HEIGHT + GRID_TOP_INSET + GRID_BOTTOM_INSET + 2.;
            f64::from(chrome + self.layout.height.clamp(48., 520. - chrome))
        })
    }

    pub fn reveal(&self, index: usize, cx: &mut Context<PanelSpike>) {
        if let Some(tile) = self.layout.tiles.get(index) {
            self.bar.update(cx, |bar, cx| {
                bar.reveal_band(tile.band, std::time::Instant::now(), cx)
            });
        }
    }
}

impl PanelSpike {
    pub(super) fn reset_clipboard(&mut self, cx: &mut Context<Self>) {
        self.close_clip_preview(cx);
        self.clipboard.crops.clear(cx);
        self.clipboard.revision = None;
        self.clipboard.layout = Layout::default();
        self.clipboard.bar.update(cx, |bar, _| bar.reset());
    }

    pub(super) fn sync_clipboard(
        &mut self,
        visible: bool,
        show: u64,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        if !visible {
            if self.clipboard.revision.is_some() {
                self.reset_clipboard(cx);
                cx.notify();
            }
            return;
        }
        if let Some((lease, _)) = &self.clipboard.preview
            && !self.state.lock().is_ok_and(|s| lease.source(&s).is_some())
        {
            self.close_clip_preview(cx);
        }
        if self.clipboard.show == show && self.clipboard.revision == Some(revision) {
            return;
        }
        self.pointer_active = false;
        self.probe_on_render = false;
        self.pointer_probe = None;
        self.result_menu = None;
        let layout = Layout::pack(
            self.rows
                .iter()
                .map(|r| r.tile_size.unwrap_or(TileSize::Small)),
        );
        self.clipboard.scroll.reset(layout.bands.len());
        self.clipboard.scroll.scroll_to(ListOffset::default());
        self.clipboard.bar.update(cx, |bar, _| {
            bar.reset();
            bar.set_bands(layout.bands.iter().map(|(_, h)| *h), 0.);
        });
        self.clipboard.crops.clear(cx);
        self.clipboard.layout = layout;
        self.clipboard.revision = Some(revision);
        self.clipboard.show = show;
        cx.notify();
    }

    fn close_clip_preview(&mut self, cx: &mut Context<Self>) {
        if let Some((_, state)) = self.clipboard.preview.take() {
            if let ImageState::Ready(image) = state {
                // The current window can still be borrowed by a click handler.
                cx.defer(move |cx| cx.drop_image(image, None));
            }
            cx.notify();
        }
    }
    fn preview_clip(&mut self, lease: Lease, cx: &mut Context<Self>) {
        if self.clipboard.revision != Some(lease.revision)
            || !self.state.lock().is_ok_and(|s| lease.source(&s).is_some())
        {
            return;
        }
        self.choose_result(lease.index, false, cx);
        self.close_clip_preview(cx);
        self.clipboard.preview = Some((lease, ImageState::Waiting));
        self.load_clip_preview(cx);
        cx.notify();
    }
    fn load_clip_preview(&mut self, cx: &mut Context<Self>) {
        if self.clipboard.loading {
            return;
        }
        let Some((lease, ImageState::Waiting)) = &self.clipboard.preview else {
            return;
        };
        let lease = lease.clone();
        let Some(source) = self.state.lock().ok().and_then(|s| lease.source(&s)) else {
            return;
        };
        self.clipboard.loading = true;
        cx.spawn(async move |this, cx| {
            // Single flight, including after Back/reopen. Decode & BGRA conversion
            // never run in render or on the host/GPUI foreground thread.
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    source.read().map(|mut rgba| {
                        for pixel in rgba.chunks_exact_mut(4) {
                            pixel.swap(0, 2);
                        }
                        Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.clipboard.loading = false;
                if this
                    .clipboard
                    .preview
                    .as_ref()
                    .is_some_and(|(wanted, _)| *wanted == lease)
                {
                    if this.state.lock().is_ok_and(|s| lease.source(&s).is_some()) {
                        this.clipboard.preview = Some((
                            lease,
                            decoded.map_or(ImageState::Unavailable, ImageState::Ready),
                        ));
                    } else {
                        this.close_clip_preview(cx);
                    }
                    cx.notify();
                } else {
                    this.load_clip_preview(cx);
                }
            });
        })
        .detach();
    }

    fn clip_keys(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.search.read(cx).is_composing() {
            return;
        }
        let k = &e.keystroke;
        if self.handle_result_menu_key(e, w, cx) {
            return;
        }
        let preview = self.clipboard.preview.is_some();
        let current = self.selected_index();
        let lease = Lease {
            show: self.clipboard.show,
            index: current,
            revision: self.rows_revision,
            query: self.query.clone(),
        };
        if !k.modifiers.modified() && matches!(k.key.as_str(), "escape" | "tab") {
            if !e.is_held {
                self.consumed_surface_key = Some(if k.key == "escape" { "escape" } else { "tab" });
                if preview {
                    self.close_clip_preview(cx);
                } else {
                    self.back_from_clipboard(lease.show, lease.revision, lease.query);
                }
            }
        } else if !k.modifiers.modified()
            && k.key == "space"
            && (preview || self.rows.get(current).is_some_and(|r| r.image_clip))
        {
            if !e.is_held {
                self.consumed_surface_key = Some("space");
                if preview {
                    self.close_clip_preview(cx)
                } else {
                    self.preview_clip(lease, cx);
                }
            }
        } else if !k.modifiers.modified() && k.key == "enter" {
            if !e.is_held {
                self.consumed_surface_key = Some("enter");
                if let Some((wanted, _)) = &self.clipboard.preview {
                    self.submit_row(wanted.index, wanted.revision, wanted.query.clone());
                } else {
                    self.submit_row(current, lease.revision, lease.query);
                }
            }
        } else if !preview && let Some(key) = results_capture_key(&k.key, k.modifiers, true) {
            let count = self.rows.len();
            let next = match key {
                ResultsKey::Grid(Direction::Left) => current.checked_sub(1),
                ResultsKey::Grid(Direction::Right) => current.checked_add(1).filter(|&i| i < count),
                ResultsKey::Grid(dir) => self
                    .clipboard
                    .layout
                    .vertical(current, matches!(dir, Direction::Down)),
                ResultsKey::First => (count > 0).then_some(0),
                ResultsKey::Last => count.checked_sub(1),
                _ => None,
            };
            self.pointer_active = false;
            if let Some(index) = next {
                self.choose_result(index, true, cx);
            }
        } else {
            return;
        }
        w.prevent_default();
        cx.stop_propagation();
    }

    fn back_from_clipboard(&self, show: u64, revision: u64, query: Arc<str>) {
        let _ = self.events.send(OverlayEvent::ClipboardBack {
            show,
            rows_revision: revision,
            query,
        });
    }

    pub(super) fn render_clipboard(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = std::time::Instant::now();
        if self
            .clipboard
            .bar
            .update(cx, |bar, _| bar.advance_scroll(now))
        {
            w.request_animation_frame();
        }
        let t = self.theme;
        let preview = self.clipboard.preview.is_some();
        let revision = self.rows_revision;
        let query = self.query.clone();
        let selected = self.selected_index();
        let show = self.clipboard.show;
        let preview_lease = Lease {
            show,
            revision,
            query: query.clone(),
            index: selected,
        };
        let keycap = |label: &'static str| {
            div()
                .px(px(5.))
                .h(px(18.))
                .flex()
                .items_center()
                .rounded(t.r_xs)
                .border_1()
                .border_color(t.sel_border)
                .bg(t.kbd_bg)
                .text_color(t.secondary_label())
                .text_size(px(11.))
                .line_height(px(14.))
                .child(label)
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(28.))
                .px(px(8.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .rounded(t.r_sm)
                .border_1()
                .border_color(t.sel_border)
                .text_size(px(12.))
                .line_height(px(16.))
                .cursor_pointer()
                .hover(move |s| s.bg(t.hover))
                .active(move |s| s.bg(t.pressed))
                .child(label)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
        };
        let toolbar = div()
            .h(px(TOOLBAR_HEIGHT))
            .w_full()
            .px(px(CONTENT_INSET))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(t.divider)
            .text_size(px(12.))
            .text_color(t.text)
            .child(
                button(
                    if preview {
                        "clipboard-back-preview"
                    } else {
                        "clipboard-back-results"
                    },
                    if preview {
                        "‹ History"
                    } else {
                        "‹ Results"
                    },
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.clipboard.show != show
                        || this.clipboard.revision != Some(revision)
                        || this.clipboard.preview.is_some() != preview
                    {
                        return;
                    }
                    if preview {
                        this.close_clip_preview(cx);
                    } else {
                        this.back_from_clipboard(show, revision, query.clone());
                    }
                })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if preview {
                        "Image preview"
                    } else {
                        "Clipboard history"
                    }),
            )
            .when(
                !preview && self.rows.get(selected).is_some_and(|r| r.image_clip),
                |bar| {
                    bar.child(
                        button("clipboard-preview", "Preview")
                            .child(keycap("Space"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.preview_clip(preview_lease.clone(), cx)
                            })),
                    )
                },
            )
            .when(!preview && !self.rows.is_empty(), |bar| {
                bar.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(6.))
                        .text_color(t.secondary_label())
                        .child("Copy")
                        .child(keycap("Enter")),
                )
            })
            .when_some(
                self.clipboard.preview.as_ref().map(|(l, _)| l.clone()),
                |bar, l| {
                    bar.child(
                        button("clipboard-copy", "Copy")
                            .child(keycap("Enter"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                if this
                                    .clipboard
                                    .preview
                                    .as_ref()
                                    .is_some_and(|(active, _)| *active == l)
                                    && this.state.lock().is_ok_and(|s| l.source(&s).is_some())
                                {
                                    this.submit_row(l.index, l.revision, l.query.clone());
                                }
                            })),
                    )
                },
            );
        let body = if let Some((_, state)) = &self.clipboard.preview {
            // One padding box for every preview state; no extra bottom gap.
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .p(px(CONTENT_INSET))
                .overflow_hidden()
                .child(match state {
                    ImageState::Ready(image) => img(ImageSource::Render(image.clone()))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    ImageState::Waiting => self.render_notice("Loading image…", false),
                    ImageState::Unavailable => self.render_notice("Full image unavailable", false),
                })
                .into_any_element()
        } else {
            let width = (f32::from(w.viewport_size().width)
                - 2.
                - 2. * CONTENT_INSET
                - gpui_grid::SCROLLBAR_GUTTER)
                .max(1.);
            let column = ((width - GAP * (COLS - 1) as f32) / COLS as f32).max(1.);
            self.clipboard.crops.resize(column, cx);
            let tiles = list(
                self.clipboard.scroll.clone(),
                cx.processor(move |this, i: usize, _, cx| {
                    let Some((range, h)) = this.clipboard.layout.bands.get(i).cloned() else {
                        return div().into_any_element();
                    };
                    div()
                        .relative()
                        .w_full()
                        .h(px(h))
                        .children(range.map(|i| this.clip_tile(i, column, cx)))
                        .into_any_element()
                }),
            )
            .flex_1()
            .min_h(px(0.));
            div()
                .flex()
                .flex_col()
                .flex_1()
                .relative()
                .min_h(px(0.))
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button.is_none() && this.last_pointer != Some(e.position) {
                        this.clipboard
                            .bar
                            .update(cx, |bar, cx| bar.note_viewport_activity(cx));
                    }
                }))
                .pt(px(GRID_TOP_INSET))
                .pb(px(GRID_BOTTOM_INSET))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .child(tiles)
                        .child(ResultsScrollbar::element(
                            self.clipboard.bar.clone(),
                            t.scrollbar_thumb,
                            true,
                            true,
                        )),
                )
                .child(ResultsScrollbar::wheel_capture(self.clipboard.bar.clone()))
                .into_any_element()
        };
        let body = if crate::overlay::platform::animations_enabled() {
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .child(body)
                .with_animation(
                    ("clipboard-body", usize::from(preview)),
                    Animation::new(super::motion::CONTENT),
                    |body, t| {
                        body.opacity(1. - 0.15 * (1. - t).powi(3))
                            .relative()
                            .top(px(4.0 * (1. - t).powi(3)))
                    },
                )
                .into_any_element()
        } else {
            body
        };
        self.panel_root()
            .flex()
            .flex_col()
            .text_color(t.text)
            .font_family(LauncherType::family())
            .capture_key_down(cx.listener(Self::clip_keys))
            .on_mouse_move(cx.listener(Self::remember_pointer))
            .child(self.render_search_row(true, w, cx))
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    fn clip_tile(&mut self, i: usize, column: f32, cx: &mut Context<Self>) -> AnyElement {
        let tile = &self.clipboard.layout.tiles[i];
        let row = &self.rows[i];
        let t = self.theme;
        let width = tile.columns as f32 * (column + GAP) - GAP;
        let image = row
            .thumbnail
            .as_ref()
            .and_then(|thumb| self.thumbnails.get(&thumb.key));
        let content = if let Some(image) = image {
            self.clipboard.crops.tile(
                image.image.clone(),
                width - 2.,
                tile.height - 2.,
                t.r_xl - px(1.),
            )
        } else {
            let large = row.tile_size == Some(TileSize::Large);
            let clamp = if large {
                10
            } else if row.tile_size == Some(TileSize::Medium) {
                4
            } else {
                5
            };
            div()
                .p(px(12.))
                .overflow_hidden()
                .child(
                    div()
                        .line_clamp(clamp)
                        .text_size(px(if large { 13. } else { 12. }))
                        .line_height(px(if large { 18.2 } else { 16.8 }))
                        .child(if row.image_clip {
                            "Image".to_owned()
                        } else {
                            row.title.clone()
                        }),
                )
                .into_any_element()
        };
        div()
            .id((self.row_element_scope.clone(), i))
            .absolute()
            .top(px(tile.y))
            .left(px(CONTENT_INSET + tile.col as f32 * (column + GAP)))
            .w(px(width))
            .h(px(tile.height))
            .rounded(t.r_xl)
            .overflow_hidden()
            .bg(if row.selected { t.sel } else { t.kbd_bg })
            .border_1()
            .border_color(if row.selected { t.focus } else { t.sel_border })
            .cursor_pointer()
            .hover(move |s| s.bg(t.sel))
            .on_mouse_move(self.highlight_on_pointer_move(i, cx))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_click(self.activate_element(i, cx))
            .child(content)
            .into_any_element()
    }
}
