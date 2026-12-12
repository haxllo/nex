//! A single popup with pinned navigation. The compact controls in its header
//! are links, not live switches. Use the same revision-bound press as the list.
use super::{Choice, Menu, Page, menu_model::Row};
use crate::overlay::gpui_chrome::glyph;
use gpui::{prelude::*, *};

impl Menu {
    fn secondary(&self) -> Rgba {
        rgb(if self.light { 0x51545d } else { 0xbdc0c8 })
    }
    fn rule(&self) -> Rgba {
        rgb(if self.light { 0xdedfe4 } else { 0x38393e })
    }
    fn accent(&self) -> Rgba {
        rgb(if self.light { 0x393fa5 } else { 0xb5b8ff })
    }

    fn target(&self, i: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let button = div()
            .id(("controls-item", i))
            .rounded(px(6.))
            .flex()
            .items_center()
            .border_1()
            .border_color(transparent_black());
        let Some(choice) = self.panel.rows[i].choice else {
            return button;
        };
        let revision = self.revision;
        let hover = rgb(if self.light { 0xebecf4 } else { 0x303139 });
        let focus = rgb(if self.light { 0x5659ce } else { 0x9498ff });
        button
            .cursor_pointer()
            .when(self.selected == Some(i), |s| {
                s.bg(hover).border_color(focus)
            })
            .hover(move |s| s.bg(hover))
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
            }))
    }

    pub(super) fn center_header(&self, page: Page, cx: &mut Context<Self>) -> Div {
        let narrow = self.band.w as i64 * 96 < self.band.dpi as i64 * 298;
        let mut header = div()
            .h(px(36.))
            .px(px(4.))
            .pb(px(4.))
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(self.rule());
        if page.overview() {
            header = header.child(
                div()
                    .pl(px(5.))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child("Controls"),
            );
            for (index, icon) in ["bar-wifi.svg", "bar-bluetooth.svg"]
                .into_iter()
                .enumerate()
            {
                header = header.child(
                    self.target(index, cx)
                        .h(px(28.))
                        .px(px(5.))
                        .gap(px(4.))
                        .flex_none()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(glyph(icon, 15., self.secondary()))
                        .when(!narrow, |s| s.child(self.panel.rows[index].label.clone())),
                );
            }
        } else {
            header = header
                .child(
                    self.target(0, cx)
                        .h(px(28.))
                        .px(px(4.))
                        .gap(px(3.))
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.))
                        .text_color(self.accent())
                        .child(glyph("power-back.svg", 15., self.accent()))
                        .when(!narrow, |s| s.child("Controls")),
                )
                .child(
                    div()
                        .pl(px(6.))
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.))
                        .child(self.panel.title),
                )
                .when(!self.panel.badge.is_empty(), |s| {
                    s.child(
                        div()
                            .text_size(px(11.))
                            .text_color(self.secondary())
                            .max_w(px(92.))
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
        let ink = rgb(self.ink);
        let home = page == Page::Home;
        let mut section = div().flex_none();
        if row.separator {
            section = section.child(
                div()
                    .py(px(2.))
                    .px(px(8.))
                    .child(div().h(px(1.)).bg(self.rule())),
            );
        }
        let (icon, chevron) = match row.choice {
            Some(Choice::Navigate(Page::Outputs)) => ("bar-sound.svg", "bar-chevron.svg"),
            Some(Choice::Navigate(Page::Home)) => ("bar-sound.svg", "controls-up.svg"),
            Some(Choice::Navigate(Page::Mixer)) => ("controls-mixer.svg", "controls-next.svg"),
            Some(Choice::Navigate(Page::Display)) => ("controls-sun.svg", "controls-next.svg"),
            _ => ("controls-output.svg", ""),
        };
        let h = if home {
            64.
        } else if chevron.is_empty() {
            32.
        } else {
            33.
        };
        let label = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(1.))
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
        let item = self
            .target(i, cx)
            .px(px(8.))
            .gap(px(9.))
            .h(px(h))
            .child(glyph(icon, 16., ink).flex_none())
            .child(label)
            .when(!row.detail.is_empty() && !row.checked, |s| {
                s.child(
                    div()
                        .flex_none()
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
            });
        section.child(item)
    }
}
