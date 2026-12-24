//! A single popup with pinned navigation. The compact controls in its header
//! are links, not live switches. Use the same revision-bound press as the list.
use super::super::center::{self, HomeRow, TILE_COUNT, Tile};
use super::{Menu, Page, Rail, rhythm};
use crate::overlay::gpui_chrome::glyph;
use crate::overlay::{gpui_theme::Theme, gpui_widgets::tooltip};
use gpui::{prelude::*, *};

impl Menu {
    pub(super) fn center_header(&self, mut header: Div, page: Page, cx: &mut Context<Self>) -> Div {
        if page == Page::Home {
            return header.px(px(8.)).child("Control Center");
        }
        header = header
            .child(
                self.target(0, cx)
                    .size(px(rhythm::BUTTON))
                    .justify_center()
                    .rounded(px(11.))
                    .bg(self.hover_fill())
                    .child(glyph("power-back.svg", 15., self.body_ink()))
                    .tooltip(tooltip(self.theme, "Back")),
            )
            .child(div().min_w_0().flex_1().truncate().child(self.panel.title))
            .when(!self.panel.badge.is_empty(), |s| {
                s.child(
                    div()
                        .pr(px(4.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.secondary())
                        .max_w(px(80.))
                        .truncate()
                        .child(self.panel.badge),
                )
            });
        header
    }
}

// Keep the icon faces aligned even when one sits inside a bordered target.
const TILE_INSET: f32 = 10.;
const RAIL_INSET: f32 = 12.;

impl Menu {
    pub(super) fn bento(&self) -> Option<[Tile; TILE_COUNT]> {
        (self.page == Some(Page::Home))
            .then(|| center::home_tiles(self.band.w, self.band.h, self.band.dpi))
            .flatten()
    }

    fn home_theme(&self, tile: usize) -> Theme {
        self.optic
            .as_ref()
            .and_then(|o| o.ink_at(tile))
            .map(|tone| Theme::for_mode(tone.mode()).optical_glass())
            .unwrap_or(self.theme)
    }

    /// The base face is either a verified lens, clipped Acrylic, or a real
    /// solid tile. Don't paint an opaque wash over optical Glass.
    fn shell(&self, t: Tile, theme: Theme) -> Div {
        let scale = self.band.dpi as f32 / 96.;
        let optical = self.optic.as_ref().and_then(|o| o.ink()).is_some();
        div()
            .absolute()
            .left(px(t.x as f32 / scale))
            .top(px(t.y as f32 / scale))
            .w(px(t.w as f32 / scale))
            .h(px(t.h as f32 / scale))
            .rounded(px(f32::from(t.radius)))
            .overflow_hidden()
            .text_color(theme.text)
            .when(!optical, |d| {
                d.bg(theme.panel_surface)
                    .border(px(1. / scale))
                    .border_color(theme.border)
            })
    }

    /// Same revision-bound pointer contract as a normal menu row. A disabled
    /// control still exists visually but cannot emit an action.
    fn home_button(&self, row: HomeRow, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        self.home_button_inner(row, theme, cx, true)
    }

    /// Icon-only toggles in the utility group hover their icon circle instead
    /// of painting a rectangular cell around the icon and its label.
    fn home_button_icon(
        &self,
        row: HomeRow,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.home_button_inner(row, theme, cx, false)
    }

    fn home_button_inner(
        &self,
        row: HomeRow,
        theme: Theme,
        cx: &mut Context<Self>,
        hover_cell: bool,
    ) -> Stateful<Div> {
        let i = row.index();
        let r = &self.panel.rows[i];
        let choice = r.choice;
        let face = match row {
            HomeRow::WifiToggle | HomeRow::BluetoothToggle if r.checked => super::Face::Accent,
            HomeRow::WifiToggle
            | HomeRow::BluetoothToggle
            | HomeRow::Previous
            | HomeRow::PlayPause
            | HomeRow::Next
            | HomeRow::Outputs
            | HomeRow::Display
            | HomeRow::VolumeMute => super::Face::Raised,
            _ => super::Face::Plain,
        };
        let (hover, pressed) = super::feedback(theme, face);
        let tooltip_text = if choice.is_some_and(|c| self.pending_change(c)) {
            "Waiting for confirmation".to_owned()
        } else if r.detail.is_empty() {
            r.label.clone()
        } else {
            format!("{} — {}", r.label, r.detail)
        };
        let content = div()
            .id(("center-control", i))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(transparent_black())
            .when(self.keyboard_focus && self.selected == Some(i), |d| {
                d.border_color(theme.focus)
            })
            .tooltip(tooltip(theme, tooltip_text));
        let Some(choice) = choice else {
            return content.opacity(0.44);
        };
        if self.pending_change(choice) {
            return content.opacity(0.58);
        }
        let revision = self.revision;
        content
            .cursor_pointer()
            .when(hover_cell, move |d| d.hover(move |d| d.bg(hover)))
            .when(hover_cell, move |d| d.active(move |d| d.bg(pressed)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, _, _| {
                    v.keyboard_focus = false;
                    v.pressed =
                        (v.presented && v.revision == revision).then_some((revision, choice));
                }),
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if v.presented
                    && v.revision == revision
                    && v.pressed.take() == Some((revision, choice))
                {
                    v.selected = Some(i);
                    v.activate(choice, cx);
                    cx.notify();
                }
            }))
    }

    fn rule(&self, theme: Theme) -> Div {
        div()
            .mx(px(RAIL_INSET))
            .flex_none()
            .h(px(96. / self.band.dpi as f32))
            .bg(theme.divider)
    }

    fn connectivity_row(
        &self,
        theme: Theme,
        toggle: HomeRow,
        route: HomeRow,
        icon: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.panel.rows[toggle.index()];
        let dest = &self.panel.rows[route.index()];
        let mut quiet = theme.text;
        quiet.a = 0.10;
        let enabled = state.checked && state.choice.is_some();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .px(px(TILE_INSET))
            .gap(px(2.))
            .child(
                self.home_button(toggle, theme, cx)
                    .size(px(32.))
                    .flex_none()
                    .bg(if enabled { super::blue(theme) } else { quiet })
                    .child(glyph(
                        icon,
                        18.,
                        if enabled { rgb(0xffffff) } else { theme.text },
                    )),
            )
            .child(
                self.home_button(route, theme, cx)
                    .flex_1()
                    .min_w_0()
                    .h(px(38.))
                    .px(px(3.))
                    .rounded(px(13.))
                    .justify_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .line_height(px(17.))
                                    .child(dest.label.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(theme.text_dim)
                                    .text_size(px(11.))
                                    .line_height(px(14.))
                                    .child(dest.detail.clone()),
                            ),
                    )
                    .child(glyph("controls-next.svg", 12., theme.text_dim).flex_none()),
            )
    }

    pub(super) fn media_content(&self, detail: bool, cx: &mut Context<Self>) -> Div {
        let theme = if detail {
            self.theme
        } else {
            self.home_theme(1)
        };
        let index = if detail { 1 } else { HomeRow::Playing.index() };
        let song = &self.panel.rows[index];
        let active = if detail {
            self.panel.rows[3].meta.is_some()
        } else {
            song.meta.is_some()
        };
        let playing = self.panel.rows[index + 2].detail == "Playing";
        let mut tint = theme.text;
        tint.a = 0.11;
        let art = div()
            .size(px(if detail { 64. } else { 32. }))
            .flex_none()
            .rounded(px(if detail { 16. } else { 9. }))
            .flex()
            .items_center()
            .justify_center()
            .bg(if active { rgb(0xa9634b) } else { tint })
            .child(glyph(
                "controls-music.svg",
                if detail { 29. } else { 17. },
                if active {
                    rgb(0xffffff)
                } else {
                    theme.text_dim
                },
            ));
        let info = div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(if detail { 12. } else { 6. }))
            .child(art)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(if detail { 16. } else { 11.5 }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(song.label.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(if detail { 13. } else { 11. }))
                            .line_height(px(15.))
                            .text_color(theme.text_dim)
                            .child(if detail {
                                song.meta.clone().unwrap_or_default()
                            } else {
                                song.detail.clone()
                            }),
                    )
                    .when(detail && !song.detail.is_empty(), |s| {
                        s.child(
                            div()
                                .truncate()
                                .text_color(theme.text_dim)
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .child(song.detail.clone()),
                        )
                    }),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .justify_between()
            .px(px(if detail {
                rhythm::INSET
            } else {
                TILE_INSET - 2.
            }))
            .py(px(8.));
        body = if detail {
            body.h(px(162.)).child(info)
        } else {
            body.size_full().child(
                self.home_button(HomeRow::Playing, theme, cx)
                    .rounded(px(15.))
                    .px(px(1.))
                    .h(px(38.))
                    .child(info),
            )
        };
        let mut transport = div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(if detail { 0. } else { 2. }));
        for (j, (row, icon)) in [
            (HomeRow::Previous, "media-prev.svg"),
            (
                HomeRow::PlayPause,
                if playing {
                    "media-pause.svg"
                } else {
                    "media-play.svg"
                },
            ),
            (HomeRow::Next, "media-next.svg"),
        ]
        .into_iter()
        .enumerate()
        {
            let button = if detail {
                self.target(j + 2, cx).rounded_full().justify_center()
            } else {
                self.home_button(row, theme, cx)
            };
            transport = transport.child(
                button
                    .size(px(if detail { 46. } else { 32. }))
                    .when(j == 1, |s| s.bg(tint))
                    .when(detail && self.panel.rows[j + 2].choice.is_none(), |s| {
                        s.opacity(0.4)
                    })
                    .child(glyph(icon, if detail { 23. } else { 18. }, theme.text)),
            );
        }
        body.child(transport)
    }

    fn home_rail(&self, theme: Theme, output: bool, cx: &mut Context<Self>) -> Div {
        let (id, rail, route, label) = if output {
            (HomeRow::Volume, Rail::Output, HomeRow::Outputs, "Sound")
        } else {
            (
                HomeRow::Brightness,
                Rail::Brightness,
                HomeRow::Display,
                "Display",
            )
        };
        let i = id.index();
        let value = self.panel.rows[i].level;
        let text = value
            .map(|n| format!("{}%", self.visual_level(rail, n)))
            .unwrap_or_else(|| "Unavailable".into());
        let mut track = div()
            .relative()
            .flex_1()
            .min_w_0()
            .rounded_full()
            .border_1()
            .border_color(transparent_black())
            .when(self.keyboard_focus && self.selected == Some(i), |d| {
                d.border_color(theme.focus)
            });
        track = if let Some(n) = value {
            track.child(self.level_track(i, rail, n, theme, cx))
        } else {
            track.child(self.disabled_track(rail, theme))
        };
        let header = div()
            .flex()
            .items_center()
            .h(px(22.))
            .gap(px(8.))
            // 24 px shortcut + 4 px row gap keeps the value right-aligned
            // with the end of the slider track.
            .pr(px(28.))
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(18.))
                    .text_size(px(13.))
                    .child(label),
            )
            .when(output, |d| {
                d.child(
                    self.home_button(HomeRow::VolumeMute, theme, cx)
                        .w(px(26.))
                        .h(px(22.))
                        .child(glyph(
                            if self.panel.rows[HomeRow::VolumeMute.index()].checked {
                                "bar-muted.svg"
                            } else {
                                "bar-sound.svg"
                            },
                            15.,
                            theme.text,
                        )),
                )
            })
            .child(
                div()
                    .text_color(theme.text_dim)
                    .line_height(px(14.))
                    .text_size(px(11.))
                    .child(text),
            );
        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .px(px(RAIL_INSET))
            .gap(px(2.))
            .child(header)
            .child(
                div().flex().items_center().gap(px(4.)).child(track).child(
                    self.home_button(route, theme, cx)
                        .size(px(24.))
                        .flex_none()
                        .child(glyph("controls-next.svg", 13., theme.text_dim)),
                ),
            )
    }

    fn utility_row(
        &self,
        theme: Theme,
        items: [(HomeRow, &'static str, &'static str); 4],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut line = div()
            .flex_1()
            .flex()
            .min_h_0()
            .items_center()
            .px(px(TILE_INSET))
            .py(px(4.))
            .gap(px(2.));
        for (row, label, icon) in items {
            let r = &self.panel.rows[row.index()];
            let label = if matches!(row, HomeRow::Focus) && r.detail == "Session active" {
                "Focus on"
            } else {
                label
            };
            let on = r.checked && r.choice.is_some();
            let (hover, pressed) = super::feedback(
                theme,
                if on {
                    super::Face::Accent
                } else {
                    super::Face::Raised
                },
            );
            line = line.child(
                self.home_button_icon(row, theme, cx)
                    .group("utility-cell")
                    .rounded(px(13.))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .id(("center-toggle-icon", row.index()))
                            .size(px(30.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(on, |d| d.bg(super::blue(theme)))
                            .when(r.choice.is_some_and(|c| !self.pending_change(c)), |d| {
                                d.group_hover("utility-cell", move |s| s.bg(hover))
                                    .group_active("utility-cell", move |s| s.bg(pressed))
                            })
                            .child(glyph(
                                icon,
                                18.,
                                if on { rgb(0xffffff) } else { theme.text },
                            )),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.5))
                            .line_height(px(13.))
                            .text_color(theme.text_dim)
                            .child(label),
                    ),
            );
        }
        line
    }

    pub(super) fn home_bento(&self, cx: &mut Context<Self>) -> Div {
        let Some(t) = self.bento() else { return div() };
        let [radio, media, rails, tools] = std::array::from_fn(|i| self.home_theme(i));
        let mic = self.panel.rows[HomeRow::Mic.index()].checked;
        div()
            .size_full()
            .relative()
            .child(
                self.shell(t[0], radio)
                    .flex()
                    .flex_col()
                    .child(self.connectivity_row(
                        radio,
                        HomeRow::WifiToggle,
                        HomeRow::Wifi,
                        "bar-wifi.svg",
                        cx,
                    ))
                    .child(self.rule(radio))
                    .child(self.connectivity_row(
                        radio,
                        HomeRow::BluetoothToggle,
                        HomeRow::Bluetooth,
                        "bar-bluetooth.svg",
                        cx,
                    )),
            )
            .child(self.shell(t[1], media).child(self.media_content(false, cx)))
            .child(
                self.shell(t[2], rails)
                    .flex()
                    .flex_col()
                    .child(self.home_rail(rails, true, cx))
                    .child(self.rule(rails))
                    .child(self.home_rail(rails, false, cx)),
            )
            .child(
                self.shell(t[3], tools)
                    .flex()
                    .flex_col()
                    .child(self.utility_row(
                        tools,
                        [
                            (HomeRow::Focus, "Focus", "controls-moon.svg"),
                            (
                                HomeRow::Mic,
                                "Mic",
                                if mic {
                                    "controls-mic-off.svg"
                                } else {
                                    "controls-mic.svg"
                                },
                            ),
                            (HomeRow::Cast, "Cast", "controls-cast.svg"),
                            (HomeRow::Mixer, "Mixer", "controls-mixer.svg"),
                        ],
                        cx,
                    ))
                    .child(self.rule(tools))
                    .child(self.utility_row(
                        tools,
                        [
                            (HomeRow::TaskView, "Task view", "controls-task-view.svg"),
                            (HomeRow::Dock, "Dock hide", "controls-dock.svg"),
                            (HomeRow::Settings, "Settings", "settings.svg"),
                            (HomeRow::Tools, "More", "controls-more.svg"),
                        ],
                        cx,
                    )),
            )
    }
}
