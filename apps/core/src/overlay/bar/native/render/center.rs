//! Page-free Control Center strip. The centered *clock* is the flex pivot;
//! equal zero-basis side lanes absorb device, privacy and update changes.
use super::super::policy::{DATE_CAP, OUTPUT_CAP, SIDE_INSET, TIME_CAP, center_layout};
use super::{Hit, STATUS_FONT, Strip, Tones, alpha, glyph};
use crate::overlay::gpui_theme::LauncherType;
use gpui::{prelude::*, *};

fn divider(ink: Rgba) -> Div {
    div().flex_none().w(px(1.)).h(px(14.)).bg(alpha(ink, 0.16))
}

impl Strip {
    pub(super) fn center_strip(&self) -> Div {
        let m = &self.model;
        let ink = rgb(m.ink);
        let tones = Tones::new(m.light_surface);
        let accent = rgb(if m.light_surface { 0x5659ce } else { 0x9498ff });
        let layout = center_layout(self.band.w, self.band.dpi);
        let brand = self
            .button("bar-menu", Hit::Menu)
            .px(px(7.))
            .gap(px(7.))
            .child(glyph("brand.svg", 16., ink))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Nex"))
            // Whether or not an update is available, retain the same hit rect.
            .child(
                div()
                    .size(px(5.))
                    .rounded_full()
                    .when(m.update.is_some(), |s| s.bg(accent)),
            );
        let search = self
            .button("bar-search", Hit::Search)
            .px(px(8.))
            .gap(px(7.))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .child(glyph("search.svg", 16., ink))
            .child(if layout.long_search {
                "Search apps and files"
            } else {
                "Search"
            });
        let lane = || div().min_w_0().flex_1().flex().items_center().gap(px(6.));
        let left = lane().child(brand).child(divider(ink)).child(search);

        let clock = self
            .button("bar-clock", Hit::Clock)
            .px(px(8.))
            .gap(px(10.))
            .font(STATUS_FONT.clone())
            .when(layout.date && !m.clock.date.is_empty(), |s| {
                s.child(
                    div()
                        .max_w(px(DATE_CAP as f32))
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .child(m.clock.date.clone()),
                )
            })
            .child(
                div()
                    .max_w(px(TIME_CAP as f32))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(m.clock.time.clone()),
            );

        let mut right = lane()
            .justify_end()
            .font(STATUS_FONT.clone())
            .text_size(px(12.));
        if m.privacy.camera {
            right = right.child(glyph("controls-camera.svg", 16., rgb(tones.camera)));
        }
        if m.privacy.microphone {
            let mic = rgb(tones.microphone);
            right = right
                .child(glyph("controls-mic.svg", 16., mic))
                .when(layout.mic_label, |s| {
                    s.child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(mic)
                            .child("Mic in use"),
                    )
                });
        }
        if m.privacy.microphone || m.privacy.camera {
            right = right.child(divider(ink));
        }

        let mut controls = self
            .button("bar-controls", Hit::Controls)
            .px(px(8.))
            .gap(px(11.))
            .child(glyph(
                if m.muted {
                    "bar-muted.svg"
                } else {
                    "controls-output.svg"
                },
                16.,
                ink,
            ));
        if let Some(name) = m.mic_output.as_ref().filter(|_| layout.output_label) {
            controls = controls.child(
                div()
                    .max_w(px(OUTPUT_CAP as f32))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("Default: {name}")),
            );
        }
        controls = controls.child(glyph(
            if m.wired {
                "bar-wired.svg"
            } else {
                "bar-wifi.svg"
            },
            16.,
            if m.network {
                ink
            } else {
                alpha(ink, tones.off)
            },
        ));
        if let Some(b) = m.battery {
            let color = tones
                .battery_warning(b.percent, b.charging)
                .map(rgb)
                .unwrap_or(ink);
            let percent = b.percent.min(100);
            let meter = div()
                .flex_none()
                .flex()
                .items_center()
                .w(px(19.))
                .h(px(10.))
                .border_1()
                .border_color(alpha(color, 0.78))
                .rounded(px(2.))
                .p(px(1.))
                .child(
                    div()
                        .h_full()
                        .w(px(15. * f32::from(percent) / 100.))
                        .rounded(px(1.))
                        .bg(color),
                );
            controls = controls.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .text_color(color)
                    .when(b.charging, |s| {
                        s.child(glyph("command-generic.svg", 11., color))
                    })
                    .child(div().pr(px(5.)).child(format!("{percent}%")))
                    .child(meter)
                    .child(
                        div()
                            .ml(px(1.))
                            .w(px(2.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(alpha(color, 0.78)),
                    ),
            );
        }
        controls = controls.child(glyph("controls-home.svg", 17., ink)).when(
            m.open == Some(Hit::Controls),
            |s| {
                s.child(
                    div()
                        .absolute()
                        .bottom(px(-2.))
                        .left(px(7.))
                        .right(px(7.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(accent),
                )
            },
        );
        div()
            .flex()
            .size_full()
            .items_center()
            .px(px(SIDE_INSET))
            .whitespace_nowrap()
            .overflow_hidden()
            .border_b_1()
            .border_color(alpha(ink, 0.13))
            .font_family(LauncherType::FAMILY)
            .text_size(px(13.))
            .line_height(px(17.))
            .text_color(ink)
            .bg(rgb(m.surface))
            .child(left)
            .child(clock)
            .child(right.child(controls))
    }
}
