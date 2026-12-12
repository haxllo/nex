//! GPUI painter and input only. Popup commands and machine actions stay with the owner.
mod appearance;
use super::{Control, Events, Hit, Model, Prepare, Reply, window as win};
use crate::overlay::{gpui_chrome::glyph, gpui_theme::LauncherType};
use appearance::{
    CLOCK_DIVIDER, CONTROL, CONTROL_W, GLYPH, GROUP_RADIUS, GROUP_TINT, HAIRLINE, RADIUS,
    SEARCH_HOVER, SEARCH_IDLE, SEARCH_PRESSED, StatusInk, Tones,
};
use gpui::{prelude::*, *};
use raw_window_handle::HasWindowHandle;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

// DirectWrite can shape the bundled Inter figures with the same "tnum" feature
// as the WebView clock. Share the descriptor instead of allocating it each tick.
static STATUS_FONT: LazyLock<Font> = LazyLock::new(|| Font {
    features: FontFeatures(Arc::new(vec![("tnum".into(), 1)])),
    ..font(LauncherType::FAMILY)
});

struct Strip {
    model: Model,
    band: win::Band,
    hwnd: isize,
    token: usize,
    alive: Arc<AtomicBool>,
    events: Events,
    first: Rc<Cell<bool>>,
    overflowed: Rc<Cell<bool>>,
}
pub(super) fn start(p: Prepare, cx: &mut App) {
    if !p.alive.load(Ordering::Acquire) {
        return;
    }
    let scale = p.band.dpi as f32 / 96.;
    let bounds = Bounds::new(
        point(px(p.band.x as f32 / scale), px(p.band.y as f32 / scale)),
        size(px(p.band.w as f32 / scale), px(p.band.h as f32 / scale)),
    );
    let Ok(handle) = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            focus: false,
            show: false,
            is_resizable: false,
            titlebar: None,
            ..Default::default()
        },
        |_, cx| {
            cx.new(|_| Strip {
                band: p.band,
                token: p.token,
                hwnd: 0,
                model: p.model,
                alive: p.alive.clone(),
                events: p.events.clone(),
                first: Rc::new(Cell::new(false)),
                overflowed: Rc::new(Cell::new(false)),
            })
        },
    ) else {
        return;
    };
    let prepared = handle
        .update(cx, |v, w, cx| {
            let Some(hwnd) = w.window_handle().ok().and_then(|h| match h.as_raw() {
                raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            }) else {
                return false;
            };
            if !p.alive.load(Ordering::Acquire) || !win::prepare(hwnd, p.token, p.band) {
                return false;
            }
            v.hwnd = hwnd;
            cx.notify();
            true
        })
        .unwrap_or(false);
    if !prepared {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(msg) = p.control.recv().await {
            if !p.alive.load(Ordering::Acquire) {
                break;
            }
            if handle
                .update(cx, |v, _, cx| match msg {
                    Control::Model(m) => {
                        v.model = m;
                        cx.notify();
                    }
                    Control::Ping => {
                        let _ = p.events.send(Reply::Pong);
                    }
                })
                .is_err()
            {
                break;
            }
        }
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    })
    .detach();
}
fn alpha(mut c: Rgba, a: f32) -> Rgba {
    c.a = a;
    c
}
impl Strip {
    fn button(&self, id: &'static str, hit: Hit) -> Stateful<Div> {
        let tx = self.events.clone();
        let live = self.alive.clone();
        let ink = rgb(self.model.ink);
        div()
            .id(id)
            .group(id)
            .flex()
            .flex_shrink_0()
            .h(px(CONTROL))
            .rounded(px(RADIUS))
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| match hit {
                Hit::Search => s
                    .bg(alpha(ink, SEARCH_HOVER))
                    .border_color(alpha(ink, 0.22)),
                Hit::Update => s.bg(alpha(ink, SEARCH_HOVER)).text_color(ink),
                _ => s.bg(alpha(ink, 0.08)),
            })
            .active(move |s| {
                s.bg(alpha(
                    ink,
                    if hit == Hit::Search {
                        SEARCH_PRESSED
                    } else {
                        0.15
                    },
                ))
            })
            .on_click(move |_, _, _| {
                if live.load(Ordering::Acquire) {
                    let _ = tx.send(Reply::Hit(hit));
                }
            })
    }
    // Identical outer shape, but no group-level click target: only the
    // existing individual controls can open a popup.
    fn cluster(&self) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(1.))
            .px(px(1.))
            .rounded(px(GROUP_RADIUS))
            .bg(alpha(rgb(self.model.ink), GROUP_TINT))
    }
    fn icon(
        &self,
        id: &'static str,
        hit: Hit,
        path: &'static str,
        state: StatusInk,
    ) -> impl IntoElement {
        let ink = rgb(self.model.ink);
        let tones = Tones::new(self.model.light_surface);
        self.button(id, hit).w(px(CONTROL_W)).child(
            glyph(path, GLYPH, alpha(ink, state.opacity(tones)))
                .group_hover(id, move |s| s.text_color(alpha(ink, state.hover()))),
        )
    }
}
impl Render for Strip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let m = &self.model;
        let fg = rgb(m.ink);
        let tones = Tones::new(m.light_surface);
        let layout = super::policy::layout(self.band.w, self.band.dpi);
        let wide = layout.date;
        let group_gap = if layout.dense { 4. } else { 8. };
        let edge = if m.light_surface {
            rgba(0x00000017)
        } else {
            rgba(0xffffff1a)
        };
        let search = self
            .button("bar-search", Hit::Search)
            .gap(px(7.))
            .w(px(layout.search))
            .rounded_full()
            .bg(alpha(fg, SEARCH_IDLE))
            .border_1()
            .border_color(alpha(fg, HAIRLINE))
            .child(glyph("bar-search.svg", GLYPH, alpha(fg, tones.secondary)))
            .child(div().text_color(alpha(fg, tones.secondary)).child("Search"));
        let menu = self
            .button("bar-menu", Hit::Menu)
            .pl(px(7.))
            .pr(px(5.))
            .gap(px(5.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(12.))
                    .child("Nex"),
            )
            .child(glyph("bar-chevron.svg", 10., alpha(fg, tones.secondary)));
        let mut left = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(group_gap))
            .child(menu);
        if let Some(version) = &m.update {
            // Keep updates with Nex. The optional version is bounded so even a
            // long release label cannot consume the centered Search lane.
            let mut update = self
                .button("bar-update", Hit::Update)
                .px(px(7.))
                .gap(px(5.))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(alpha(fg, 0.85))
                .bg(alpha(fg, GROUP_TINT))
                .child("Update");
            if !layout.dense {
                update = update.child(
                    div()
                        .max_w(px(88.))
                        .truncate()
                        .text_color(alpha(fg, tones.secondary))
                        .child(version.clone()),
                );
            }
            left = left.child(update);
        }
        let mut right = div()
            .relative()
            .flex_none()
            .font(STATUS_FONT.clone())
            .whitespace_nowrap()
            .flex()
            .items_center()
            .gap(px(group_gap));
        if m.privacy.microphone || m.privacy.camera {
            let mut privacy = div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(2.));
            for (active, tint) in [
                (m.privacy.microphone, tones.microphone),
                (m.privacy.camera, tones.camera),
            ] {
                if active {
                    privacy = privacy.child(div().size(px(5.)).rounded_full().bg(rgb(tint)));
                }
            }
            right = right.child(privacy);
        }
        let connection = self
            .cluster()
            .child(self.icon(
                "bar-network",
                Hit::Network,
                if m.wired {
                    "bar-wired.svg"
                } else {
                    "bar-wifi.svg"
                },
                StatusInk::from_state(m.network, false),
            ))
            .child(self.icon(
                "bar-bluetooth",
                Hit::Bluetooth,
                "bar-bluetooth.svg",
                StatusInk::from_state(m.bluetooth, false),
            ));
        let mut device = self
            .cluster()
            .child(self.icon(
                "bar-sound",
                Hit::Sound,
                if m.muted {
                    "bar-muted.svg"
                } else {
                    "bar-sound.svg"
                },
                StatusInk::from_state(m.audio_on, m.muted),
            ))
            .child(self.icon(
                "bar-cc",
                Hit::Display,
                "bar-display.svg",
                StatusInk::Control,
            ));
        if let Some(b) = m.battery {
            let ink = tones
                .battery_warning(b.percent, b.charging)
                .map(rgb)
                .unwrap_or_else(|| alpha(fg, 0.85));
            let mut battery = div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .pl(px(3.))
                .pr(px(6.))
                .text_size(px(10.5))
                .text_color(ink);
            if b.charging {
                battery = battery.child(div().w(px(4.)).h(px(8.)).rounded(px(1.)).bg(ink))
            }
            device = device.child(battery.child(format!("{}%", b.percent)));
        }
        let mut clock = self.button("bar-clock", Hit::Clock).px(px(5.)).gap(px(6.));
        if wide {
            clock = clock.child(
                div()
                    .text_color(alpha(fg, tones.secondary))
                    .child(m.clock.date.clone()),
            );
        }
        right = right
            .child(connection)
            .child(device)
            .child(
                div()
                    .w(px(1.))
                    .h(px(12.))
                    .flex_none()
                    .bg(alpha(fg, CLOCK_DIVIDER)),
            )
            .child(
                clock.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(m.clock.time.clone()),
                ),
            );
        let overflowed = self.overflowed.clone();
        let fault = self.events.clone();
        let right = div()
            .flex_1()
            .min_w_0()
            .flex()
            .justify_end()
            .overflow_hidden()
            .child(
                right.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            if !super::policy::status_fits(
                                f32::from(window.viewport_size().width),
                                layout.search,
                                f32::from(bounds.size.width),
                            ) && !overflowed.replace(true)
                            {
                                let _ = fault.send(Reply::UnsupportedLayout);
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
            );
        let first = self.first.clone();
        let events = self.events.clone();
        let alive = self.alive.clone();
        let band = self.band;
        let hwnd = self.hwnd;
        let token = self.token;
        let valid = hwnd != 0 && !m.clock.time.is_empty();
        div()
            .relative()
            .flex()
            .size_full()
            .items_center()
            .px(px(super::policy::SIDE_INSET))
            .gap(px(super::policy::LANE_GAP))
            .overflow_hidden()
            .border_b_1()
            .border_color(edge)
            .font_family(LauncherType::FAMILY)
            .text_size(px(12.))
            .line_height(px(15.))
            .text_color(fg)
            .bg(rgb(m.surface))
            .child(left)
            .child(search)
            .child(right)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        if !valid || first.get() || !alive.load(Ordering::Acquire) {
                            return;
                        }
                        let dimension =
                            |n: Pixels| (f32::from(n) * w.scale_factor()).round() as i32;
                        let viewport = w.viewport_size();
                        if bounds.size.height <= px(0.)
                            || dimension(viewport.width) != band.w
                            || dimension(viewport.height) != band.h
                        {
                            return;
                        }
                        first.set(true);
                        win::finish_paint(hwnd);
                        w.on_next_frame(move |_, _| {
                            if alive.load(Ordering::Acquire)
                                && win::owned(hwnd, token)
                                && win::placed(hwnd, band)
                            {
                                let _ = events.send(Reply::Frame(hwnd));
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}
