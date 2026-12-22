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
                cx.background_executor().timer(std::time::Duration::from_millis(650)).await;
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
        self.drag.filter(|(r,rev,_)| *r==rail && *rev==self.revision)
            .map(|(_,_,v)|v)
            .or_else(|| self.last_set.filter(|(r,_,t)| *r==rail && t.elapsed()<std::time::Duration::from_millis(650)).map(|(_,v,_)|v))
            .unwrap_or(level)
    }
    pub(super) fn level_row(
        &self, index: usize, rail: Rail, label: &str, level: u8, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let value=self.visual_level(rail,level);
        div().id(("popup-slider",index)).flex_none().flex().flex_col()
            .h(px(rhythm::SLIDER-rhythm::CARD_GAP)).w_full()
            .border(px(rhythm::STROKE)).border_color(transparent_black())
            .px(px(rhythm::TARGET_PAD)).rounded(px(rhythm::CARD_RADIUS))
            .font_weight(FontWeight::MEDIUM).text_size(px(13.))
            .when(self.keyboard_focus && self.selected==Some(index),|s| s.bg(self.theme.sel).border_color(self.theme.sel_border))
            .child(div().flex().h(px(26.-rhythm::STROKE)).items_center().gap(px(rhythm::GAP))
                .child(div().min_w_0().flex_1().truncate().child(label.to_owned()))
                .child(div().flex_none().text_size(px(12.)).text_color(self.secondary()).child(format!("{value}%"))))
            .child(self.level_track(index,rail,level,self.theme,cx))
    }

    pub(super) fn level_track(&self,index:usize,rail:Rail,level:u8,theme:crate::overlay::gpui_theme::Theme,cx:&mut Context<Self>) -> impl IntoElement {
        let bounds=Rc::new(Cell::<Option<Bounds<Pixels>>>::new(None));
        let measured=bounds.clone();
        let down=bounds.clone();
        let moved=bounds.clone();
        let up=bounds.clone();
        let revision=self.revision;
        let value=self.visual_level(rail,level);
        let accent=theme.accent;
        let track=theme.track;
        let knob=theme.accent_fg;
        let mut hover = theme.text; hover.a = 0.06;
        div()
                    .id(("popup-slider-track", index))
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(24.))
                    .w_full()
                    .cursor_pointer()
                    .rounded(px(8.))
                    .hover(move |s| s.bg(hover))
                    .child(
                        div()
                            .w_full()
                            .h(px(8.))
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
                                            .right(px(-7.))
                                            .size(px(14.))
                                            .rounded_full()
                                            .bg(knob)
                                            .border(px(2.))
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
