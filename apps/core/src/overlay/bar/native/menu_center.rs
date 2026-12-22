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
