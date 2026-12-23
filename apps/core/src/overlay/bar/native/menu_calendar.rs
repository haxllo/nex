//! Calendar and explicit per-item actions share the menu's scroll, focus,
//! keyboard, foreground restoration, clipping and DPI lifetime.
use super::super::{calendar, menu_model::Row};
use super::{Choice, Context, Menu, Ordering, div, px, rhythm};
use crate::overlay::{gpui_chrome::glyph, gpui_widgets::tooltip};
use gpui::{prelude::*, *};

impl Menu {
    /// The host keeps its original scoped receipts. Only the visible tab
    /// participates in keyboard traversal and the local scroll index.
    pub(super) fn clock_page(source: &super::Panel, notices: bool) -> super::Panel {
        let count = source
            .rows
            .iter()
            .filter(|r| matches!(r.choice, Some(Choice::Dismiss(_))))
            .count();
        let mut rows = vec![
            Row::new("Calendar", "", Some(Choice::ClockTab(false))),
            Row::new(
                if count > 0 {
                    format!("Notifications · {count}")
                } else {
                    "Notifications".into()
                },
                "",
                Some(Choice::ClockTab(true)),
            ),
        ];
        if notices {
            rows.extend(source.rows.iter().skip(2).cloned());
            if let Some(first) = rows.get_mut(2) {
                first.separator = false;
                first.label = "Recent".into();
            }
        }
        let mut settings = source.rows[usize::from(notices)].clone();
        settings.separator = true;
        rows.push(settings);
        super::Panel {
            title: source.title,
            badge: source.badge,
            rows,
        }
    }

    pub(super) fn switch_clock(&mut self, notices: bool, cx: &mut Context<Self>) {
        if let Some(source) = self.clock_source.as_ref() {
            self.panel = Self::clock_page(source, notices);
            self.notices = notices;
            self.selected = Some(usize::from(notices));
            self.confirming = false;
            self.pressed = None;
            self.scroll = ScrollHandle::new();
            cx.notify();
        }
    }

    pub(super) fn clock_header(&self, cx: &mut Context<Self>) -> Div {
        let (clock, _) = super::super::clock::read(std::time::Instant::now());
        let mut fill = self.body_ink();
        fill.a = 0.08;
        let mut selected = fill;
        selected.a = 0.16;
        let mut tabs = div().flex().rounded_full().p(px(2.)).bg(fill).h(px(32.));
        for i in 0..2 {
            tabs = tabs.child(
                self.target(i, cx)
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .rounded_full()
                    .when(i == usize::from(self.notices), |d| d.bg(selected))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().truncate().child(self.panel.rows[i].label.clone())),
            );
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .pl(px(4.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child(clock.date),
            )
            .child(
                div()
                    .pl(px(4.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(26.))
                    .line_height(px(34.))
                    .child(clock.time),
            )
            .child(tabs)
    }

    pub(super) fn change_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some(cal) = &mut self.calendar {
            cal.refresh(calendar::today());
            cal.change(delta);
            self.calendar_labels = None;
            self.selected = None;
            self.keyboard_focus = false;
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
        enabled: bool,
        rtl: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (hover, pressed) = super::feedback(self.theme, super::Face::Raised);
        let ink = self.body_ink();
        let hint = match direction {
            -1 => "Previous month",
            1 => "Next month",
            _ => "Return to today (T)",
        };
        let button = div()
            .id(label)
            .flex_none()
            .h(px(30.))
            .w(px(if direction == 0 { 54. } else { 30. }))
            .flex()
            .justify_center()
            .items_center()
            .rounded(px(rhythm::RADIUS))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(direction == 0, |s| s.child("Today"))
            .when(direction != 0, |s| {
                s.child(glyph(
                    if (direction < 0) ^ rtl {
                        "pin-prev.svg"
                    } else {
                        "pin-next.svg"
                    },
                    16.,
                    ink,
                ))
            });
        button
            .when(!enabled, |s| s.opacity(0.48))
            .when(enabled, |s| {
                s.cursor_pointer()
                    .tooltip(tooltip(self.theme, hint.to_owned()))
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(pressed))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.presented && !v.done && v.lifetime.live.load(Ordering::Acquire) {
                            v.change_month(direction, cx);
                        }
                    }))
            })
    }

    pub(super) fn month_grid(
        &self,
        cal: calendar::Calendar,
        locale: &calendar::Labels,
        cx: &mut Context<Self>,
    ) -> Div {
        let cells = cal.month.cells(locale.first, cal.today);
        let quiet = self.secondary();
        let accent = self.accent();
        let accent_fg = rgb(0xffffff);
        let prev = cal.month.navigate(-1) != cal.month;
        let next = cal.month.navigate(1) != cal.month;
        let browsed = cal.month != cal.today.month;
        let narrow = self.band.w as i64 * 96 < self.band.dpi as i64 * 264;
        let controls = div()
            .flex()
            .items_center()
            .flex_none()
            .gap(px(2.))
            .child(self.month_button("calendar-today", 0, browsed, locale.rtl, cx))
            .child(self.month_button("calendar-prev", -1, prev, locale.rtl, cx))
            .child(self.month_button("calendar-next", 1, next, locale.rtl, cx));
        let title = div()
            .pl(px(rhythm::INSET))
            .min_w_0()
            .flex_1()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .child(locale.title.clone());
        let header = if narrow {
            div()
                .flex()
                .flex_col()
                .gap(px(rhythm::SMALL_GAP))
                .child(title)
                .child(controls)
        } else {
            div()
                .flex()
                .items_center()
                .h(px(rhythm::ROW))
                .gap(px(rhythm::SMALL_GAP))
                .child(title)
                .child(controls)
        };
        let width = self.band.w as f32 * 96. / self.band.dpi as f32;
        let day_size = ((width - 40.) / 7.).clamp(12., 26.);
        let mut grid = div()
            .mx(px(2.))
            .rounded(px(rhythm::CARD_RADIUS))
            .px(px(rhythm::SMALL_GAP))
            .pb(px(6.))
            .child(header);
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
            .px(px(rhythm::SMALL_GAP))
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
            let mut row = div()
                .px(px(rhythm::SMALL_GAP))
                .flex()
                .items_center()
                .h(px(27.));
            for i in 0..7 {
                let d = week[col(i)];
                row = row.child(
                    cell().child(
                        div()
                            .size(px(day_size))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(if narrow { 11. } else { 13. }))
                            .when(!d.current, |s| s.text_color(quiet))
                            .when(d.today, |s| {
                                s.bg(accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(accent_fg)
                            })
                            .child(d.number.to_string()),
                    ),
                );
            }
            grid = grid.child(row);
        }
        div().flex_none().child(grid)
    }

    pub(super) fn notification_row(
        &self,
        i: usize,
        row: &Row,
        choice: Choice,
        cx: &mut Context<Self>,
    ) -> Div {
        let clear = choice == Choice::ClearShown;
        let quiet = self.secondary();
        let label = match (clear, self.confirming) {
            (true, true) => "Confirm clear",
            (true, false) => "Clear shown",
            _ => "Dismiss",
        };
        let button = self
            .target(i, cx)
            .flex_none()
            .w(px(if clear { 106. } else { 28. }))
            .justify_center()
            .h(px(if clear { rhythm::BUTTON } else { 28. }))
            .when(!clear, |s| s.rounded_full())
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.accent())
            .when(clear && self.confirming, |s| {
                s.text_color(self.theme.danger)
            })
            .when(clear, |s| s.child(label))
            .when(!clear, |s| {
                s.child(glyph("controls-close.svg", 13., quiet))
                    .tooltip(tooltip(self.theme, "Dismiss"))
            });
        if clear {
            // Count heading and scoped batch action share a rail; confirmation
            // changes only the button ink/text, not the physical hit target.
            return self.section(row.separator).child(
                div()
                    .h(px(rhythm::ROW))
                    .px(px(rhythm::INSET))
                    .flex()
                    .items_center()
                    .gap(px(rhythm::SMALL_GAP))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.))
                            .text_color(quiet)
                            .child(row.label.clone()),
                    )
                    .child(button),
            );
        }
        let mut content = div().min_w_0().flex_1().flex().flex_col().gap(px(3.));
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
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.))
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

        self.section(row.separator).child(
            div()
                .mx(px(2.))
                .my(px(2.))
                .rounded(px(rhythm::CARD_RADIUS))
                .bg(self.hover_fill())
                .pl(px(rhythm::INSET + 2.))
                .pr(px(2.))
                .py(px(rhythm::SMALL_GAP + 2.))
                .flex()
                .gap(px(rhythm::GAP))
                .items_center()
                .child(glyph("controls-bell.svg", 17., quiet))
                .child(content)
                .child(button),
        )
    }
}
