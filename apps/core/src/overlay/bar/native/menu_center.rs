//! A single popup with pinned navigation. The compact controls in its header
//! are links, not live switches. Use the same revision-bound press as the list.
use super::{Choice, Menu, Page, menu_model::Row, rhythm};
use crate::overlay::gpui_chrome::glyph;
use gpui::{prelude::*, *};

impl Menu {
    pub(super) fn center_header(&self, mut header: Div, page: Page, cx: &mut Context<Self>) -> Div {
        let narrow = self.band.w as i64 * 96 < self.band.dpi as i64 * 298;
        if page.overview() {
            // Peer routes share the full header rail. Keep both names
            // available at ordinary widths and the icons at narrow widths.
            for (index, icon) in ["bar-wifi.svg", "bar-bluetooth.svg"]
                .into_iter()
                .enumerate()
            {
                header = header.child(
                    self.target(index, cx)
                        .h(px(rhythm::BUTTON))
                        .gap(px(rhythm::SMALL_GAP))
                        .flex_1()
                        .min_w_0()
                        .justify_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(glyph(icon, 16., self.accent()))
                        .when(!narrow, |s| s.child(self.panel.rows[index].label.clone())),
                );
            }
        } else {
            header = header
                .child(
                    self.target(0, cx)
                        .h(px(rhythm::BUTTON))
                        .gap(px(rhythm::SMALL_GAP))
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.))
                        .text_color(self.accent())
                        .child(glyph("power-back.svg", 15., self.accent()))
                        .when(!narrow, |s| s.child("Controls")),
                )
                .child(div().min_w_0().flex_1().truncate().child(self.panel.title))
                .when(!self.panel.badge.is_empty(), |s| {
                    s.child(
                        div()
                            .pr(px(rhythm::INSET))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.secondary())
                            .max_w(px(100.))
                            .truncate()
                            .child(self.panel.badge),
                    )
                });
        }
        header
    }

    pub(super) fn center_row(
        &self,
        page: Page,
        i: usize,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> Div {
        let ink = self.body_ink();
        let home = page == Page::Home;
        let section = self.section(row.separator);
        let (icon, chevron) = match row.choice {
            Some(Choice::Navigate(Page::Outputs)) => ("bar-sound.svg", "bar-chevron.svg"),
            Some(Choice::Navigate(Page::Home)) => ("bar-sound.svg", "controls-up.svg"),
            Some(Choice::Navigate(Page::Mixer)) => ("controls-mixer.svg", "controls-next.svg"),
            Some(Choice::Navigate(Page::Display)) => ("controls-sun.svg", "controls-next.svg"),
            _ => ("controls-output.svg", ""),
        };
        let h = if home { rhythm::DOUBLE } else { rhythm::ROW };
        let tile_h = (h - rhythm::CARD_GAP).max(16.);
        let fill = self.card_fill();
        let label = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(row.label.clone()),
            )
            .when_some(row.meta.as_ref(), |s, meta| {
                s.child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(self.secondary())
                        .child(meta.clone()),
                )
            });
        // Keep the numeric value available even when the meter is empty.
        let percent = row.detail.strip_suffix('%').and_then(|v| v.parse::<u8>().ok());
        let item = self
            .target(i, cx)
            .h(px(tile_h))
            .when(home, |s| s.child(div().w(px(24.)).flex_none().flex().justify_center()
                .child(glyph(icon, 19., self.accent()))))
            .when(!home, |s| s.child(glyph(icon, 16., ink).flex_none()))
            .child(label)
            .when_some(percent.filter(|_| home && self.band.w * 96 >= self.band.dpi as i32 * 298), |s, n| {
                s.child(div().flex_none().w(px(38.)).h(px(3.)).rounded_full()
                    .bg(self.theme.track)
                    .child(div().h_full().w(px(0.38 * f32::from(n.min(100))))
                        .rounded_full().bg(self.accent())))
            })
            .when(!row.detail.is_empty() && !row.checked, |s| {
                s.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(self.secondary())
                        .child(row.detail.clone()),
                )
            })
            .when(!chevron.is_empty(), |s| {
                s.child(glyph(chevron, 13., self.secondary()).flex_none())
            })
            .when(row.checked, |s| {
                s.child(glyph("controls-check.svg", 16., self.accent()).flex_none())
            })
            .w_full()
            .rounded(px(rhythm::CARD_RADIUS))
            .bg(fill);
        section.child(
            div()
                .w_full()
                .px(px(2.))
                .h(px(h))
                .flex()
                .items_center()
                .child(item),
        )
    }
}

impl Menu {
    fn bento_tile(
        &self,
        index: usize,
        icon: &'static str,
        label: String,
        detail: String,
        meta: Option<String>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ink = self.body_ink();
        let accent = self.accent();
        let secondary = self.secondary();
        let focus = self.focus_ink();
        let hover = self.theme.hover_strong;
        let pressed = self.theme.pressed;
        let selected = self.theme.sel;
        let edge = {
            let mut c = ink;
            c.a = 0.075;
            c
        };
        let fill = self.card_fill();
        let media = {
            let mut c = ink;
            c.a = 0.08;
            c
        };
        let percent = detail
            .strip_suffix('%')
            .and_then(|value| value.parse::<u8>().ok());
        let mut tile = div()
            .id(("popup-tile", index))
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(16.))
            .border_1()
            .border_color(edge)
            .bg(fill)
            .when(self.selected == Some(index), |s| {
                s.bg(selected).border_color(focus)
            })
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed));
        if let Some(choice) = self.panel.rows.get(index).and_then(|row| row.choice) {
            let revision = self.revision;
            tile = tile
                .cursor_pointer()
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
        }
        let mut copy = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .child(label),
            )
            .when(!detail.is_empty(), |s| {
                s.child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(secondary)
                        .child(detail),
                )
            });
        if let Some(meta) = meta.filter(|m| !m.is_empty()) {
            copy = copy.child(
                div()
                    .truncate()
                    .text_size(px(10.5))
                    .text_color(secondary)
                    .child(meta),
            );
        }
        let content = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(
                div()
                    .size(px(30.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(media)
                    .child(glyph(icon, 16., ink)),
            )
            .child(copy);
        tile = tile.child(content);
        if let Some(value) = percent {
            tile = tile.child(
                div()
                    .w_full()
                    .h(px(3.))
                    .rounded_full()
                    .bg(self.theme.track)
                    .child(
                        div()
                            .h_full()
                            .w(relative(f32::from(value.min(100)) / 100.))
                            .rounded_full()
                            .bg(accent),
                    ),
            );
        }
        tile
    }

    pub(super) fn home_bento(&self, cx: &mut Context<Self>) -> Div {
        let row = |i: usize| self.panel.rows.get(i);
        let label = |i: usize| row(i).map(|r| r.label.clone()).unwrap_or_default();
        let detail = |i: usize| row(i).map(|r| r.detail.clone()).unwrap_or_default();
        let meta = |i: usize| row(i).and_then(|r| r.meta.clone());
        let sound_icon = if detail(2) == "Muted" {
            "bar-muted.svg"
        } else {
            "bar-sound.svg"
        };
        let mixer_detail = meta(3).unwrap_or_else(|| "App volume and input".into());
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(8.))
                    .child(
                        self.bento_tile(0, "bar-wifi.svg", label(0), detail(0), None, cx)
                            .flex_1(),
                    )
                    .child(
                        self.bento_tile(1, "bar-bluetooth.svg", label(1), detail(1), None, cx)
                            .flex_1(),
                    ),
            )
            .child(
                self.bento_tile(2, sound_icon, label(2), detail(2), meta(2), cx)
                    .flex_1(),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(8.))
                    .child(
                        self.bento_tile(
                            3,
                            "controls-mixer.svg",
                            "Mixer".into(),
                            mixer_detail,
                            None,
                            cx,
                        )
                        .flex_1(),
                    )
                    .child(
                        self.bento_tile(4, "controls-sun.svg", label(4), detail(4), None, cx)
                            .flex_1(),
                    ),
            )
    }
}
