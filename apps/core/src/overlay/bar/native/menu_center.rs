//! A single popup with pinned navigation. The compact controls in its header
//! are links, not live switches. Use the same revision-bound press as the list.
use super::{Choice, Menu, Page, menu_model::Row, rhythm};
use crate::overlay::gpui_chrome::glyph;
use gpui::{prelude::*, *};

impl Menu {
    pub(super) fn center_header(&self, mut header: Div, page: Page, cx: &mut Context<Self>) -> Div {
        let narrow = self.band.w as i64 * 96 < self.band.dpi as i64 * 298;
        if page.overview() {
            header = header.child(
                div()
                    .pl(px(rhythm::INSET))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child("Controls"),
            );
            for (index, icon) in ["bar-wifi.svg", "bar-bluetooth.svg"]
                .into_iter()
                .enumerate()
            {
                header = header.child(
                    self.target(index, cx)
                        .h(px(rhythm::BUTTON))
                        .gap(px(rhythm::SMALL_GAP))
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(glyph(icon, 15., self.secondary()))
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
        let item = self
            .target(i, cx)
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
