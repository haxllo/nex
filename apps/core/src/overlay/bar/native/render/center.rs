//! Search stays centered as privacy, power and audio state change.
//! Sound and network have their own anchors for direct device access.
use super::super::policy::{BUTTON, DATE_CAP, POWER, PRIVACY, SIDE_INSET, center_layout};
use super::{Hit, Reply, STATUS_FONT, Strip, Tones, alpha, glyph};
use crate::overlay::gpui_theme::{LauncherType, Theme, ThemeMode};
use crate::overlay::gpui_widgets::tooltip;
use gpui::{prelude::*, *};
use std::sync::atomic::Ordering;

fn divider(ink: Rgba) -> Div {
    div().flex_none().w(px(1.)).h(px(14.)).bg(alpha(ink, 0.16))
}

impl Strip {
    pub(super) fn center_strip(&self, wallpaper: bool) -> Stateful<Div> {
        let m = &self.model;
        let ink = rgb(m.ink);
        let glass_strip = matches!(
            self.model.material,
            super::super::acrylic::Material::Glass { .. }
        );
        let tones = if wallpaper || glass_strip {
            Tones::on_wallpaper(m.light_surface)
        } else {
            Tones::new(m.light_surface)
        };
        let accent = rgb(if m.light_surface { 0x5659ce } else { 0x9498ff });
        let tip = Theme::for_mode(if m.light_surface {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        });
        let layout = center_layout(self.band.w, self.band.dpi);
        let brand = self
            .button("bar-menu", Hit::Menu)
            .w(px(BUTTON as f32))
            .child(glyph("bar-butterfly.svg", 19., ink))
            .when(m.update.is_some(), |s| {
                s.child(
                    div()
                        .absolute()
                        .right(px(2.))
                        .top(px(2.))
                        .size(px(5.))
                        .rounded_full()
                        .bg(accent),
                )
            })
            .tooltip(tooltip(tip, "Nex menu"));
        let search = self
            .button("bar-search", Hit::Search)
            .w(px(layout.search as f32))
            .bg(alpha(ink, 0.055))
            .rounded_full()
            .px(px(8.))
            .gap(px(5.))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .child(glyph("search.svg", 16., ink))
            .child("Search")
            .tooltip(tooltip(tip, "Search apps and files"));
        let lane = || div().min_w_0().flex_1().flex().items_center().gap(px(6.));
        // Left carries the Nex menu followed by the foreground app name, like
        // the macOS menu bar; every status item lives in one consistent
        // right-hand cluster. No inline labels expand the strip when privacy or
        // output state changes.
        let mut left = lane().child(brand);
        if let Some(app) = m.app.as_ref() {
            left = left.child(divider(ink)).child(
                div()
                    .id("bar-app")
                    .min_w_0()
                    .max_w(px(190.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(alpha(ink, 0.88))
                    .child(app.clone())
                    .tooltip(tooltip(tip, format!("Foreground app — {app}"))),
            );
        }

        let clock = self
            .button("bar-clock", Hit::Clock)
            .px(px(8.))
            .gap(px(8.))
            .font(STATUS_FONT.clone())
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(12.5))
            .line_height(px(16.))
            .when(layout.date && !m.clock.date.is_empty(), |s| {
                s.child(
                    div()
                        .text_color(alpha(ink, 0.84))
                        .max_w(px(DATE_CAP as f32))
                        .truncate()
                        .child(m.clock.date.clone()),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .max_w(px(layout.time_cap as f32))
                    .truncate()
                    .child(m.clock.time.clone()),
            )
            .tooltip(tooltip(tip, "Calendar and notifications"));

        let sound_tip = if m.muted {
            "Sound — Muted".to_owned()
        } else if let Some(name) = m.mic_output.as_ref() {
            format!("Sound — {name}")
        } else {
            "Sound".to_owned()
        };
        let sound = self
            .button("bar-sound", Hit::Sound)
            .w(px(BUTTON as f32))
            .justify_center()
            .child(glyph(
                if m.muted {
                    "bar-muted.svg"
                } else {
                    "controls-output.svg"
                },
                16.,
                ink,
            ))
            .tooltip(tooltip(tip, sound_tip));

        let network = self
            .button("bar-network", Hit::Network)
            .w(px(BUTTON as f32))
            .child(glyph(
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
            ))
            .tooltip(tooltip(
                tip,
                if !m.network {
                    "Network — Offline"
                } else if m.wired {
                    "Network — Wired"
                } else {
                    "Network — Wi‑Fi"
                },
            ));
        let controls_tip = m.battery.map_or_else(
            || "Control Center".to_owned(),
            |b| {
                format!(
                    "Control Center — Battery {}%{}",
                    b.percent.min(100),
                    if b.charging { " (plugged in)" } else { "" }
                )
            },
        );
        let controls = self
            .button("bar-controls", Hit::Controls)
            .w(px(BUTTON as f32))
            .child(glyph("controls-home.svg", 17., ink))
            .tooltip(tooltip(tip, controls_tip));
        let mut power = self
            .button("bar-battery", Hit::Display)
            .w(px(POWER as f32))
            .tooltip(tooltip(tip, "Display and power"));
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
            power = power.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .text_color(color)
                    .relative()
                    .child(meter)
                    .child(
                        div()
                            .ml(px(1.))
                            .w(px(2.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(alpha(color, 0.78)),
                    )
                    .when(b.charging, |s| {
                        s.child(div().absolute().left(px(22.)).top(px(1.)).child(glyph(
                            "bar-bolt.svg",
                            8.,
                            color,
                        )))
                    }),
            );
        }
        let dismiss_events = self.events.clone();
        let dismiss_alive = self.alive.clone();
        div()
            .id("bar-surface")
            .flex()
            .size_full()
            .items_center()
            .px(px(SIDE_INSET))
            .whitespace_nowrap()
            .overflow_hidden()
            .when(!wallpaper, |s| {
                s.border_b_1().border_color(alpha(ink, 0.13))
            })
            .font_family(LauncherType::family())
            .text_size(px(13.))
            .line_height(px(17.))
            .text_color(ink)
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                if dismiss_alive.load(Ordering::Acquire) {
                    let _ = dismiss_events.send(Reply::DismissMenu);
                }
            })
            .when(wallpaper, |s| {
                s.bg(alpha(
                    rgb(if m.light_surface { 0xffffff } else { 0 }),
                    super::appearance::WALLPAPER_SCRIM,
                ))
            })
            .when(!wallpaper && !self.surface.live(), |s| s.bg(rgb(m.surface)))
            .child(left)
            .child(search)
            .child({
                let mut right = lane()
                    .justify_end()
                    .gap(px(2.))
                    .font(STATUS_FONT.clone())
                    .text_size(px(12.))
                    .child(network)
                    .child(sound);
                if m.privacy.camera {
                    right = right.child(
                        self.button("bar-privacy-camera", Hit::PrivacyCamera)
                            .w(px(PRIVACY as f32))
                            .justify_center()
                            .gap(px(3.))
                            .child(div().size(px(5.)).rounded_full().bg(rgb(tones.camera)))
                            .child(glyph("controls-camera.svg", 15., ink))
                            .tooltip(tooltip(tip, "Camera in use — open privacy settings")),
                    );
                }
                if m.privacy.microphone {
                    right = right.child(
                        self.button("bar-privacy-mic", Hit::PrivacyMic)
                            .w(px(PRIVACY as f32))
                            .justify_center()
                            .gap(px(3.))
                            .child(div().size(px(5.)).rounded_full().bg(rgb(tones.microphone)))
                            .child(glyph("controls-mic.svg", 15., ink))
                            .tooltip(tooltip(tip, "Microphone in use — open privacy settings")),
                    );
                }
                right
                    .child(controls)
                    .when(m.battery.is_some(), |d| d.child(power))
                    .child(clock)
            })
    }
}
