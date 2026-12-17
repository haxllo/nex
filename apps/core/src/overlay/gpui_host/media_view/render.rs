//! Player layout and input hit targets; dimensions mirror the WebView media selectors.
use super::*;
use crate::overlay::gpui_widgets::glass_caption;

impl PanelSpike {
    /// Keep the IME's real input entity mounted and focused even when invisible.
    /// A committed edit, including paste or IME, returns to search without replaying a key.
    pub(in crate::overlay::gpui_host) fn render_media(
        &mut self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(snap) = self.media.source.clone() else {
            return div().into_any_element();
        };
        let m = &snap.state;
        let t = self.theme;
        let playing = m.status == "playing";
        let key = m.session_key.clone();
        let drag = self.media.drag.as_ref();
        let pos = drag
            .filter(|d| d.rail == Rail::Progress)
            .and_then(|d| seek_at(d.fraction, m.seek_min_secs, m.seek_max_secs))
            .unwrap_or_else(|| self.media.clock.position(now_ms()));
        let pct = if m.duration_secs > 0. {
            (pos / m.duration_secs).clamp(0., 1.)
        } else {
            0.
        };
        let volume = drag
            .filter(|d| d.rail == Rail::Volume)
            .map_or(m.volume as f64, |d| d.fraction);
        let artist = [&m.artist, &m.album]
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" — ");
        let dots = div()
            .absolute()
            .top(px(4.))
            .right(px(8.))
            .flex()
            .items_center()
            .when_some(t.label_plate, |s, c| s.rounded_full().bg(c))
            .children(m.sessions.iter().filter(|_| m.sessions.len() > 1).map(|s| {
                let key = s.key.clone();
                let active = self
                    .media
                    .pending
                    .as_ref()
                    .map_or(key == m.session_key, |(target, _)| target == &key);
                let label = if s.title.is_empty() {
                    &s.source
                } else {
                    &s.title
                };
                let hint = format!("{label}{}", if s.playing { " (playing)" } else { "" });
                // Preserve WebView's six-DIP dots and pitch, but use the inter-dot gap for hit testing.
                div()
                    .id(SharedString::from(format!("media-source-{}", s.key)))
                    .w(px(12.))
                    .h(px(12.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(if active { t.accent } else { t.text_faint })
                            .opacity(if active {
                                1.
                            } else if s.playing {
                                0.8
                            } else {
                                0.45
                            }),
                    )
                    .tooltip(tooltip(t, hint))
                    .on_mouse_down(gpui::MouseButton::Left, |_, w, _| w.prevent_default())
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.select_media(&key, cx)),
                    )
            }));
        let title = if m.title.is_empty() {
            "Unknown track"
        } else {
            &m.title
        };
        let platter = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .size(px(148.))
            .rounded_full()
            .bg(t.icon_bg)
            .justify_center()
            .items_center()
            .child(
                div()
                    .relative()
                    .flex()
                    .justify_center()
                    .items_center()
                    .size(px(136.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(gpui::rgb(0x171717))
                    .child(
                        glyph("media-record.svg", 136., gpui::rgb(0xffffff)).with_transformation(
                            gpui::Transformation::rotate(gpui::radians(
                                self.media.phase_ms as f32 / 3600. * std::f32::consts::TAU,
                            )),
                        ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(38.))
                            .top(px(38.))
                            .flex()
                            .justify_center()
                            .items_center()
                            .size(px(60.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(t.text_faint)
                            .child(if let Some(art) = &snap.cover {
                                img(art.clone())
                                    .size_full()
                                    .rounded_full()
                                    .object_fit(gpui::ObjectFit::Cover)
                                    .into_any_element()
                            } else {
                                div()
                                    .text_size(px(22.))
                                    .text_color(t.accent_fg)
                                    .child(
                                        m.title
                                            .trim()
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().collect::<String>())
                                            .unwrap_or_default(),
                                    )
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .absolute()
                                    .top(px(27.))
                                    .left(px(27.))
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(t.text_faint),
                            ),
                    ),
            );
        let middle = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .mt(px(6.))
            .children(
                [
                    ("Previous", "media-prev.svg", Some(Transport::Previous)),
                    (
                        "Play / pause",
                        if playing {
                            "media-pause.svg"
                        } else {
                            "media-play.svg"
                        },
                        Some(Transport::Toggle),
                    ),
                    ("Next", "media-next.svg", Some(Transport::Next)),
                ]
                .map(|(label, icon, intent)| self.media_button(label, icon, intent, &key, cx)),
            )
            .when(m.volume_supported, |r| {
                r.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .ml(px(2.))
                        .pl(px(10.))
                        .border_l_1()
                        .border_color(t.divider)
                        .child(self.media_button(
                            "Mute / unmute",
                            if m.muted {
                                "media-muted.svg"
                            } else {
                                "media-volume.svg"
                            },
                            None,
                            &key,
                            cx,
                        ))
                        .child(div().w(px(84.)).child(self.media_rail(
                            Rail::Volume,
                            volume,
                            true,
                            &key,
                            &snap.track,
                            cx,
                        ))),
                )
            });
        // Preserve the normal search key/IME path. Use a tiny transparent input
        // rather than fabricating a character from its physical keyboard key.
        self.panel_root()
            .relative()
            .flex()
            .items_center()
            .px(px(23.))
            .gap(px(20.))
            .text_color(t.text)
            .font_family(LauncherType::family())
            .capture_key_down(cx.listener(Self::media_keys))
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size(px(1.))
                    .opacity(0.)
                    .overflow_hidden()
                    .child(self.search.clone()),
            )
            .child(platter)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .mb(px(6.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(t.secondary_label())
                            .child(div().flex().items_end().h(px(10.)).gap(px(2.)).children(
                                [0, 300, 600, 150].map(|offset| {
                                    let angle = (self.media.phase_ms + offset) as f32 / 900.
                                        * std::f32::consts::TAU;
                                    let h = if !playing {
                                        3.5
                                    } else if self.media.motion {
                                        6.75 - 3.25 * angle.cos()
                                    } else {
                                        10.
                                    };
                                    div().w(px(2.)).h(px(h)).rounded(px(1.)).bg(t.accent)
                                }),
                            ))
                            .child(glass_caption(t, "Now playing")),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .line_height(px(20.))
                            .truncate()
                            .child(glass_caption(t, title.to_owned())),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.text_dim)
                            .truncate()
                            .child(glass_caption(t, artist)),
                    )
                    .child(self.media_rail(
                        Rail::Progress,
                        pct,
                        m.seekable && !m.live,
                        &key,
                        &snap.track,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(11.))
                            .text_color(t.text_faint)
                            .child(glass_caption(t, time_label(pos)))
                            .child(if m.live {
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(gpui::rgb(0xe5484d))
                                    .text_color(gpui::rgb(0xffffff))
                                    .text_size(px(9.5))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("LIVE")
                                    .into_any_element()
                            } else {
                                glass_caption(t, time_label(m.duration_secs))
                            }),
                    )
                    .child(middle),
            )
            .child(dots)
            .into_any_element()
    }

    fn media_button(
        &self,
        label: &'static str,
        icon: &'static str,
        intent: Option<Transport>,
        key: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let primary = intent == Some(Transport::Toggle);
        let key = key.to_owned();
        div()
            .id(label)
            .size(px(if primary { 40. } else { 36. }))
            .rounded_full()
            .cursor_pointer()
            .flex()
            .justify_center()
            .items_center()
            .when_some(t.label_plate, |s, c| s.bg(c))
            .when(primary, |b| b.bg(t.text))
            .hover(move |b| {
                if primary {
                    b.opacity(0.88)
                } else {
                    b.bg(t.control_hover(t.sel))
                }
            })
            .active(move |b| if primary { b.opacity(0.76) } else { b.bg(t.control_press()) })
            .child(glyph(icon, 18., if primary { t.bg_opaque } else { t.text }))
            .tooltip(tooltip(t, label))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                if let Some(i) = intent.clone() {
                    this.transport(&key, i)
                } else if this.media_current(&key) {
                    this.transport(&key, Transport::ToggleMute);
                }
            }))
            .into_any_element()
    }

    fn media_rail(
        &self,
        rail: Rail,
        pct: f64,
        enabled: bool,
        key: &str,
        track: &Arc<TrackIdentity>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let measured = bounds.clone();
        let down = bounds.clone();
        let key = key.to_owned();
        let track = track.clone();
        let t = self.theme;
        let group = if rail == Rail::Volume {
            "media-volume-hover"
        } else {
            "media-seek-hover"
        };
        let p = gpui::relative(pct.clamp(0., 1.) as f32);
        let dragging = self.media.drag.as_ref().is_some_and(|d| d.rail == rail);
        div()
            .group(group)
            .id(if rail == Rail::Volume {
                "media-volume"
            } else {
                "media-seek"
            })
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(16.))
            .when(enabled, |b| b.cursor_pointer())
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .bg(t.label_plate.unwrap_or(t.track))
                    .rounded_full()
                    .child(div().h_full().w(p).rounded_full().bg(t.accent))
                    .when(enabled, |b| {
                        b.child(
                            div()
                                .absolute()
                                .top(px(-4.))
                                .left(p)
                                .ml(px(-6.))
                                .size(px(12.))
                                .rounded_full()
                                .bg(gpui::rgb(0xffffff))
                                .opacity(if dragging { 1. } else { 0. })
                                .group_hover(group, |h| h.opacity(1.)),
                        )
                    }),
            )
            .child(
                canvas(
                    move |b, _, _| {
                        measured.set(Some(b));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when(enabled, |r| {
                r.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        if !this.media_current(&key) {
                            return;
                        }
                        let Some(area) = down.get() else {
                            return;
                        };
                        this.media.drag = Some(Drag {
                            rail,
                            key: key.clone(),
                            track: track.clone(),
                            fraction: fraction_at(area, e.position),
                        });
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener({
                    let bounds = bounds.clone();
                    move |this, e: &MouseMoveEvent, _, cx| {
                        if let Some(d) = &mut this.media.drag
                            && d.rail == rail
                            && e.pressed_button == Some(MouseButton::Left)
                            && let Some(b) = bounds.get()
                        {
                            d.fraction = fraction_at(b, e.position);
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener({
                        let bounds = bounds.clone();
                        move |this, e: &MouseUpEvent, _, cx| {
                            if let Some(b) = bounds.get() {
                                this.finish_media_drag(rail, fraction_at(b, e.position), cx);
                            }
                        }
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseUpEvent, _, cx| {
                        if let Some(b) = bounds.get() {
                            this.finish_media_drag(rail, fraction_at(b, e.position), cx);
                        }
                    }),
                )
            })
            .into_any_element()
    }

    fn finish_media_drag(&mut self, rail: Rail, f: f64, cx: &mut Context<Self>) {
        if !self.media.drag.as_ref().is_some_and(|d| d.rail == rail) {
            return;
        }
        let d = self.media.drag.take().unwrap();
        cx.notify();
        let Some(snap) = self.media.source.clone() else {
            return;
        };
        let m = &snap.state;
        if !self.media_current(&d.key) || snap.track != d.track {
            return;
        }
        match rail {
            Rail::Volume if m.volume_supported => {
                self.transport(&d.key, Transport::Volume((f * 100.).round() as u8));
            }
            Rail::Progress if m.seekable && !m.live => {
                if let Some(pos) = seek_at(f, m.seek_min_secs, m.seek_max_secs) {
                    self.media.clock.seek(pos, now_ms());
                    self.transport(
                        &d.key,
                        Transport::Seek {
                            ms: (pos * 1000.).round() as u64,
                            track: d.track,
                        },
                    );
                }
            }
            _ => {}
        }
    }
}
fn fraction_at(bounds: Bounds<Pixels>, point: Point<Pixels>) -> f64 {
    (f64::from(f32::from(point.x - bounds.left()))
        / f64::from(f32::from(bounds.size.width)).max(1.))
    .clamp(0., 1.)
}
