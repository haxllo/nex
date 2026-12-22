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
    pub(super) fn send_level(&mut self, rail: Rail, value: u8) {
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
            self.last_set = Some((rail, value, Instant::now()));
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
                self.send_level(rail, value);
            }
            cx.notify();
        }
    }
    pub(super) fn level_row(
        &self,
        index: usize,
        rail: Rail,
        label: &str,
        level: u8,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let bounds = Rc::new(Cell::<Option<Bounds<Pixels>>>::new(None));
        let measured = bounds.clone();
        let down = bounds.clone();
        let moved = bounds.clone();
        let up = bounds.clone();
        let revision = self.revision;
        let value = self
            .drag
            .filter(|(r, rev, _)| *r == rail && *rev == revision)
            .map_or(level, |(_, _, v)| v);
        let accent = self.theme.accent;
        let track = self.theme.track;
        let knob = self.theme.bg_raised;
        let fill = self.card_fill();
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
            .bg(fill)
            .when(self.selected == Some(index), |s| {
                s.bg(self.theme.sel).border_color(self.theme.sel_border)
            })
            .child(
                div()
                    .flex()
                    // Keep the rail's measured position unchanged under the stroke.
                    .h(px(26. - rhythm::STROKE))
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
                    .id(("popup-slider-track", index))
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(24.))
                    .w_full()
                    .cursor_pointer()
                    .child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(track)
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .w(relative(value as f32 / 100.))
                                    .h_full()
                                    .rounded_full()
                                    .bg(accent)
                                    .child(
                                        div()
                                            .absolute()
                                            .right(px(-4.))
                                            .size(px(14.))
                                            .rounded_full()
                                            .bg(knob)
                                            .border_1()
                                            .border_color(accent),
                                    ),
                            ),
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                            if v.revision == revision
                                && v.presented
                                && let Some(value) =
                                    down.get().and_then(|b| position(b, e.position.x))
                            {
                                v.selected = Some(index);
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
                    ),
            )
    }
}
