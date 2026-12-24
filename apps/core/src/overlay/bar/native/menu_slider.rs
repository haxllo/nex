//! A scalar control shared by native device panels. Drag feedback is local;
//! exactly one typed request leaves the popup on release. Only focused rows
//! interpret Left/Right or Page Up/Down, never underlying application keys.
use super::super::level_policy;
use super::{Menu, Rail, Reply, rhythm};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Instant};
fn position(bounds: Bounds<Pixels>, x: Pixels) -> Option<u8> {
    level_policy::at(
        f32::from(x),
        f32::from(bounds.left()),
        f32::from(bounds.size.width),
    )
}
impl Menu {
    pub(super) fn send_level(&mut self, rail: Rail, value: u8, cx: &mut Context<Self>) {
        if self.done
            || !self.presented
            || !self
                .lifetime
                .live
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if self
            .events
            .send(Reply::SetLevel(
                self.lifetime.token,
                self.revision,
                rail,
                value,
            ))
            .is_ok()
        {
            let stamp = Instant::now();
            self.last_set = Some((rail, value, stamp));
            self.level_feedback = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if v.last_set.is_some_and(|(_, _, since)| since == stamp) {
                        v.last_set = None;
                        cx.notify();
                    }
                });
            }));
        }
    }
    fn release(
        &mut self,
        rail: Rail,
        b: Option<Bounds<Pixels>>,
        x: Pixels,
        cx: &mut Context<Self>,
    ) {
        if let Some((r, rev, _)) = self.drag
            && r == rail
        {
            self.drag = None;
            if rev == self.revision
                && let Some(value) = b.and_then(|b| position(b, x))
            {
                self.send_level(rail, value, cx);
            }
            cx.notify();
        }
    }

    /// Show the measured drag or just-committed value while waiting for the
    /// checked hardware binding to publish a fresh authoritative sample.
    pub(super) fn visual_level(&self, rail: Rail, level: u8) -> u8 {
        self.drag
            .filter(|(r, rev, _)| *r == rail && *rev == self.revision)
            .map(|(_, _, v)| v)
            .or_else(|| {
                self.last_set
                    .filter(|(r, _, t)| {
                        *r == rail && t.elapsed() < std::time::Duration::from_millis(650)
                    })
                    .map(|(_, v, _)| v)
            })
            .unwrap_or(level)
    }
    pub(super) fn level_row(
        &self,
        index: usize,
        rail: Rail,
        label: &str,
        level: u8,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let value = self.visual_level(rail, level);
        div()
            .id(("popup-slider", index))
            .flex_none()
            .flex()
            .flex_col()
            .h(px(rhythm::SLIDER - rhythm::CARD_GAP))
            .w_full()
            .border(px(rhythm::STROKE))
            .border_color(transparent_black())
            .px(px(rhythm::TARGET_PAD))
            .rounded(px(rhythm::CARD_RADIUS))
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(13.))
            .when(self.keyboard_focus && self.selected == Some(index), |s| {
                s.border_color(self.focus_ink())
            })
            .child(
                div()
                    .flex()
                    .h(px(22. - rhythm::STROKE))
                    .items_center()
                    .gap(px(rhythm::GAP))
                    .child(div().min_w_0().flex_1().truncate().child(label.to_owned()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(self.secondary())
                            .child(format!("{value}%")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when_some(
                        self.panel.rows.get(index + 1).and_then(|r| match r.choice {
                            Some(super::Choice::AudioMute { rail: r, was }) if r == rail => {
                                Some(was)
                            }
                            _ => None,
                        }),
                        |d, muted| {
                            let icon = match (rail, muted) {
                                (Rail::Input, true) => "controls-mic-off.svg",
                                (Rail::Input, false) => "controls-mic.svg",
                                (_, true) => "bar-muted.svg",
                                _ => "bar-sound.svg",
                            };
                            let fill = if muted {
                                super::blue(self.theme)
                            } else {
                                self.hover_fill()
                            };
                            d.child(
                                self.target(index + 1, cx)
                                    .size(px(30.))
                                    .flex_none()
                                    .rounded_full()
                                    .justify_center()
                                    .bg(fill)
                                    .tooltip(crate::overlay::gpui_widgets::tooltip(
                                        self.theme,
                                        self.panel.rows[index + 1].label.clone(),
                                    ))
                                    .child(crate::overlay::gpui_chrome::glyph(
                                        icon,
                                        16.,
                                        if muted {
                                            rgb(0xffffff)
                                        } else {
                                            self.body_ink()
                                        },
                                    )),
                            )
                        },
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(self.level_track(index, rail, level, self.theme, cx)),
                    ),
            )
    }

    pub(super) fn disabled_track(
        &self,
        rail: Rail,
        theme: crate::overlay::gpui_theme::Theme,
    ) -> Div {
        self.capsule(rail, 0, theme).opacity(0.42)
    }

    fn capsule(&self, rail: Rail, value: u8, theme: crate::overlay::gpui_theme::Theme) -> Div {
        let mut track = rgb(0x091420);
        track.a = if theme.text.r > 0.5 { 0.32 } else { 0.14 };
        let ink = if value >= 10 || theme.text.r < 0.5 {
            rgb(0x1b3048)
        } else {
            theme.text
        };
        div()
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(22.))
            .rounded_full()
            .bg(track)
            .child(
                div()
                    .h_full()
                    .w(relative(value as f32 / 100.))
                    .rounded_full()
                    .bg(rgb(0xf6f9ff)),
            )
            .when(rail == Rail::Brightness, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(6.))
                        .top(px(4.))
                        .size(px(14.))
                        .child(crate::overlay::gpui_chrome::glyph(
                            "controls-sun.svg",
                            14.,
                            ink,
                        )),
                )
            })
    }

    pub(super) fn level_track(
        &self,
        index: usize,
        rail: Rail,
        level: u8,
        theme: crate::overlay::gpui_theme::Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let bounds = Rc::new(Cell::<Option<Bounds<Pixels>>>::new(None));
        let measured = bounds.clone();
        let down = bounds.clone();
        let moved = bounds.clone();
        let up = bounds.clone();
        let revision = self.revision;
        let value = self.visual_level(rail, level);
        let mut hover = theme.text;
        hover.a = 0.06;
        let mut pressed = theme.text;
        pressed.a = 0.12;
        let dragging = self.drag.is_some_and(|(r, _, _)| r == rail);
        div()
            .id(("popup-slider-track", index))
            .relative()
            .flex()
            .items_center()
            .h(px(24.))
            .w_full()
            .cursor_pointer()
            .rounded_full()
            .hover(move |s| s.bg(hover))
            .when(dragging, move |s| s.bg(pressed))
            .child(self.capsule(rail, value, theme))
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                    if v.revision == revision
                        && v.presented
                        && let Some(value) = down.get().and_then(|b| position(b, e.position.x))
                    {
                        v.selected = Some(index);
                        v.keyboard_focus = false;
                        v.drag = Some((rail, revision, value));
                        w.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left)
                    && let Some((r, rev, value)) = &mut v.drag
                    && *r == rail
                    && *rev == revision
                    && let Some(n) = moved.get().and_then(|b| position(b, e.position.x))
                    && n != *value
                {
                    *value = n;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseUpEvent, _, cx| {
                    v.release(rail, up.get(), e.position.x, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseUpEvent, _, cx| {
                    v.release(rail, bounds.get(), e.position.x, cx)
                }),
            )
    }
}
