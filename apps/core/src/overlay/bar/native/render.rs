//! GPUI painter and input only. Popup commands and machine actions stay with the owner.
pub(super) mod appearance;
use super::{Control, Events, Hit, Model, Prepare, Reply, window as win};
use crate::overlay::{gpui_chrome::glyph, gpui_theme::LauncherType};
use appearance::{CONTROL, CONTROL_W, GLYPH, HOVER, PRESSED, RADIUS, StatusInk, Tones};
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
        crate::logging::warn("[nex][bar] GPUI preview could not create its native window");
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
            if !p.alive.load(Ordering::Acquire) {
                return false;
            }
            if let Err(reason) = win::prepare(hwnd, p.token, p.band) {
                crate::logging::warn(&format!(
                    "[nex][bar] GPUI preview could not prepare the exact native band: {reason}"
                ));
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
        // Mouse positions jitter across a wide menu title. Measure the actual
        // button edge instead, including on keyboard clicks. Normalizing it to
        // the viewport keeps popup placement independent of the WebView scale.
        let edge = Rc::new(Cell::new(0_i32));
        let painted = edge.clone();
        let button = div()
            .id(id)
            .group(id)
            .relative()
            .flex()
            .flex_shrink_0()
            .h(px(CONTROL))
            .rounded(px(RADIUS))
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(self.model.open == Some(hit), |s| s.bg(alpha(ink, PRESSED)))
            .hover(move |s| s.bg(alpha(ink, HOVER)))
            .active(move |s| s.bg(alpha(ink, PRESSED)))
            .on_click(move |_, _, _| {
                if live.load(Ordering::Acquire) {
                    let _ = tx.send(Reply::Hit(hit, edge.get()));
                }
            });
        if hit.route().is_none() {
            return button;
        }
        button.child(
            canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    let x = if hit.align_start() {
                        b.left()
                    } else {
                        b.right()
                    };
                    let width = f32::from(w.viewport_size().width).max(1.);
                    painted.set((10_000. * f32::from(x) / width).round().clamp(0., 10_000.) as i32);
                },
            )
            .absolute()
            .inset_0(),
        )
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
        let edge = alpha(fg, 0.13);
        // Menus are real Nex commands, not fake File/Edit menus pretending
        // to control the foreground app. Only the hover/press is a surface.
        let brand = self
            .button("bar-menu", Hit::Menu)
            .px(px(8.))
            .gap(px(7.))
            .child(glyph("brand.svg", 16., fg))
            .child(div().font_weight(FontWeight::BOLD).child("Nex"));
        let menu = |id, hit, label| {
            self.button(id, hit)
                .px(px(8.))
                .font_weight(FontWeight::MEDIUM)
                .child(label)
        };
        let sound_icon = if m.muted {
            "bar-muted.svg"
        } else {
            "bar-sound.svg"
        };
        let mut left = div()
            .flex()
            .flex_none()
            .items_center()
            .whitespace_nowrap()
            .child(brand)
            .child(menu("bar-search", Hit::Search, "Search"))
            .child(
                self.button("bar-sound", Hit::Sound)
                    .px(px(8.))
                    .gap(px(5.))
                    .child(glyph(
                        sound_icon,
                        GLYPH,
                        alpha(
                            fg,
                            StatusInk::from_state(m.audio_on, m.muted).opacity(tones),
                        ),
                    ))
                    .child("Sound"),
            )
            .child(menu("bar-cc", Hit::Display, "Display"));
        if let Some(version) = &m.update {
            let mut update = self
                .button("bar-update", Hit::Update)
                .px(px(8.))
                .gap(px(5.))
                .text_size(px(12.))
                .child(glyph("command-update.svg", 13., fg))
                .child("Update");
            if layout.version {
                update = update.child(
                    div()
                        .max_w(px(80.))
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
            .gap(px(2.));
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
        right = right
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
        if let Some(b) = m.battery {
            let ink = tones
                .battery_warning(b.percent, b.charging)
                .map(rgb)
                .unwrap_or(fg);
            let meter = div()
                .flex()
                .items_center()
                .w(px(18.))
                .h(px(9.))
                .border_1()
                .border_color(alpha(ink, 0.75))
                .rounded(px(2.))
                .p(px(1.))
                .child(
                    div()
                        .h_full()
                        .w(px(14. * f32::from(b.percent.min(100)) / 100.))
                        .rounded(px(1.))
                        .bg(ink),
                );
            let battery = div()
                .flex_none()
                .flex()
                .items_center()
                .px(px(6.))
                .child(meter)
                .child(div().w(px(2.)).h(px(4.)).bg(alpha(ink, 0.75)))
                .when(b.charging, |el| {
                    el.child(glyph("command-generic.svg", 11., ink))
                })
                .child(
                    div()
                        .pl(px(4.))
                        .text_size(px(12.))
                        .text_color(ink)
                        .child(format!("{}%", b.percent)),
                );
            right = right.child(battery);
        }
        let mut clock = self.button("bar-clock", Hit::Clock).px(px(8.)).gap(px(8.));
        if layout.date {
            clock = clock.child(
                div()
                    .text_color(alpha(fg, tones.secondary))
                    .child(m.clock.date.clone()),
            );
        }
        right = right.child(
            clock.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(m.clock.time.clone()),
            ),
        );
        let overflowed = self.overflowed.clone();
        let fault = self.events.clone();
        right = right.child(
            canvas(
                |_, _, _| (),
                move |b, _, window, _| {
                    if !super::policy::row_fits(
                        f32::from(window.viewport_size().width),
                        f32::from(b.right()),
                    ) && !overflowed.replace(true)
                    {
                        let _ = fault.send(Reply::UnsupportedLayout);
                    }
                },
            )
            .absolute()
            .inset_0(),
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
            .gap(px(4.))
            .overflow_hidden()
            .border_b_1()
            .border_color(edge)
            .font_family(LauncherType::FAMILY)
            .text_size(px(13.))
            .line_height(px(17.))
            .text_color(fg)
            .bg(rgb(m.surface))
            .child(left)
            .child(div().flex_1().min_w_0())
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
