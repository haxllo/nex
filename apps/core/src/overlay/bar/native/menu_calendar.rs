//! Calendar and explicit per-item actions share the menu's scroll, focus,
//! keyboard, foreground restoration, clipping and DPI lifetime.
use super::super::{calendar, menu_model::Row};
use super::{Choice, Context, Menu, MouseButton, Ordering, div, px, rgb};
use gpui::{prelude::*, *};

impl Menu {
    pub(super) fn change_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some(cal) = &mut self.calendar {
            cal.refresh(calendar::today());
            cal.change(delta);
            self.calendar_labels = None;
            self.selected = None;
            self.pressed = None;
            self.confirming = false;
            self.scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    fn month_button(
        &self,
        label: &'static str,
        direction: i32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let hover = rgb(if self.light { 0xe6e8eb } else { 0x34363b });
        div()
            .id(label)
            .flex_none()
            .h(px(26.))
            .min_w(px(26.))
            .px(px(7.))
            .flex()
            .justify_center()
            .items_center()
            .rounded(px(6.))
            .text_size(px(if direction == 0 { 12. } else { 18. }))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(label)
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.presented && !v.done && v.lifetime.live.load(Ordering::Acquire) {
                    v.change_month(direction, cx);
                }
            }))
    }

    pub(super) fn month_grid(
        &self,
        cal: calendar::Calendar,
        locale: &calendar::Labels,
        cx: &mut Context<Self>,
    ) -> Div {
        let cells = cal.month.cells(locale.first, cal.today);
        let quiet = rgb(if self.light { 0x606269 } else { 0xa4a7ae });
        let accent = rgb(if self.light { 0x2453b6 } else { 0x9dbfff });
        let mut grid = div().px(px(4.)).pb(px(6.)).child(
            div()
                .flex()
                .items_center()
                .h(px(34.))
                .gap(px(2.))
                .child(
                    div()
                        .pl(px(5.))
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(locale.title.clone()),
                )
                .child(self.month_button("Today", 0, cx))
                .child(self.month_button("‹", -1, cx))
                .child(self.month_button("›", 1, cx)),
        );
        let col = |i: usize| if locale.rtl { 6 - i } else { i };
        let cell = || {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_center()
        };
        let mut weekdays = div()
            .flex()
            .items_center()
            .h(px(24.))
            .text_color(quiet)
            .text_size(px(11.));
        for i in 0..7 {
            weekdays = weekdays
                .child(cell().child(div().truncate().child(locale.weekdays[col(i)].clone())));
        }
        grid = grid.child(weekdays);
        for week in cells.chunks_exact(7) {
            let mut row = div().flex().items_center().h(px(27.));
            for i in 0..7 {
                let d = week[col(i)];
                row = row.child(
                    cell().child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!d.current, |s| s.text_color(quiet).text_size(px(11.)))
                            .when(d.today, |s| {
                                s.bg(accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if self.light { 0xffffff } else { 0x0f1c39 }))
                            })
                            .child(d.number.to_string()),
                    ),
                );
            }
            grid = grid.child(row);
        }
        grid
    }

    pub(super) fn notification_row(
        &self,
        i: usize,
        row: &Row,
        choice: Choice,
        cx: &mut Context<Self>,
    ) -> Div {
        let clear = choice == Choice::ClearShown;
        let revision = self.revision;
        let quiet = rgb(if self.light { 0x54575b } else { 0xb3b6bb });
        let hover = rgb(if self.light { 0xe6e8eb } else { 0x34363b });
        let label = match (clear, self.confirming) {
            (true, true) => "Confirm dismissal",
            (true, false) => "Clear shown",
            _ => "Dismiss",
        };
        let button = div()
            .id(("dismiss-notification", i))
            .flex_none()
            .flex()
            .items_center()
            .px(px(7.))
            .h(px(26.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(rgb(if self.light { 0x244fa8 } else { 0xa7c4ff }))
            .when(clear && self.confirming, |s| {
                s.text_color(rgb(if self.light { 0x9e2526 } else { 0xffaaa8 }))
            })
            .when(self.selected == Some(i), |s| s.bg(hover))
            .hover(move |s| s.bg(hover))
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, _, _| {
                    v.pressed =
                        (v.presented && v.revision == revision).then_some((revision, choice));
                }),
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.presented
                    && v.revision == revision
                    && v.pressed.take() == Some((revision, choice))
                {
                    v.activate(choice, cx);
                }
            }));
        let mut content = div().min_w_0().flex_1().flex().flex_col().gap(px(1.));
        if let Some(meta) = &row.meta {
            content = content.child(
                div()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(quiet)
                    .child(meta.clone()),
            );
        }
        if !row.label.is_empty() {
            content = content.child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(row.label.clone()),
            );
        }
        if !row.detail.is_empty() {
            content = content.child(
                div()
                    .truncate()
                    .text_color(quiet)
                    .text_size(px(12.))
                    .child(row.detail.clone()),
            );
        }
        div()
            .px(px(8.))
            .py(px(7.))
            .border_t_1()
            .border_color(rgb(if self.light { 0xdddee0 } else { 0x383a3d }))
            .flex()
            .gap(px(6.))
            .items_center()
            .child(content)
            .child(button)
    }
}
