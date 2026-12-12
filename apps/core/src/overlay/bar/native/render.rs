//! GPUI painter and input only. Popup commands and machine actions stay with the owner.
use super::{Control, Events, Hit, Model, Prepare, Reply, window as win};
use crate::overlay::gpui_chrome::glyph;
use gpui::{prelude::*, *};
use raw_window_handle::HasWindowHandle;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Strip {
    backdrop: bool,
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
            // GPUI's Blurred appearance installs a best-effort, unchecked
            // legacy accent policy. Use our checked system backdrop instead.
            window_background: WindowBackgroundAppearance::Opaque,
            focus: false,
            show: false,
            is_resizable: false,
            titlebar: None,
            ..Default::default()
        },
        |_, cx| {
            cx.new(|_| Strip {
                backdrop: false,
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
            if let super::StripMaterial::SystemAcrylic { dark } = p.material
                && !win::prepare_acrylic(hwnd, dark)
            {
                let _ = p.events.send(Reply::BackdropUnavailable);
                return false;
            }
            if p.material == super::StripMaterial::LiquidGlass
                && (!win::lens_allowed(hwnd)
                    || !crate::overlay::refraction::native_lens::exclude_content(hwnd))
            {
                let _ = p.events.send(Reply::BackdropUnavailable);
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
                    Control::ShowBackdrop if p.material.transparent() => {
                        v.backdrop = true;
                        v.first.set(false);
                        cx.notify();
                    }
                    Control::ShowBackdrop => {}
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
            .flex()
            .flex_shrink_0()
            .h(px(18.))
            .rounded(px(6.))
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(alpha(ink, 0.10)))
            .active(move |s| s.bg(alpha(ink, 0.18)))
            .on_click(move |_, _, _| {
                if live.load(Ordering::Acquire) {
                    let _ = tx.send(Reply::Hit(hit));
                }
            })
    }
    fn icon(&self, id: &'static str, hit: Hit, path: &'static str, on: bool) -> impl IntoElement {
        self.button(id, hit).w(px(18.)).child(glyph(
            path,
            12.,
            alpha(rgb(self.model.ink), if on { 0.9 } else { 0.35 }),
        ))
    }
}
impl Render for Strip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let m = &self.model;
        let fg = rgb(m.ink);
        let layout = super::policy::layout(self.band.w, self.band.dpi);
        let wide = layout.date;
        let edge = if m.light_surface {
            rgba(0x00000017)
        } else {
            rgba(0xffffff1a)
        };
        let search = self
            .button("bar-search", Hit::Search)
            .gap(px(6.))
            .w(px(layout.search))
            .rounded(px(8.))
            .bg(alpha(fg, 0.08))
            .border_1()
            .border_color(edge)
            .child(glyph("bar-search.svg", 12., alpha(fg, 0.6)))
            .child(div().text_color(alpha(fg, 0.55)).child("Search"));
        let menu = self
            .button("bar-menu", Hit::Menu)
            .pl(px(9.))
            .pr(px(7.))
            .gap(px(3.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Nex"))
            .child(glyph("bar-chevron.svg", 10., fg));
        let mut right = div()
            .relative()
            .flex_none()
            .whitespace_nowrap()
            .flex()
            .items_center()
            .gap(px(2.));
        if let Some(v) = &m.update {
            right = right.child(
                self.button("bar-update", Hit::Update)
                    .px(px(5.))
                    .gap(px(4.))
                    .child(div().rounded_full().size(px(5.)).bg(rgb(0x34c759)))
                    .child(v.clone()),
            );
        }
        for (active, tint) in [
            (m.privacy.microphone, 0xff9f0a),
            (m.privacy.camera, 0x32d74b),
        ] {
            if active {
                right = right.child(div().size(px(5.)).rounded_full().bg(rgb(tint)));
            }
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
                m.network,
            ))
            .child(self.icon(
                "bar-bluetooth",
                Hit::Bluetooth,
                "bar-bluetooth.svg",
                m.bluetooth,
            ))
            .child(self.icon(
                "bar-sound",
                Hit::Sound,
                if m.muted {
                    "bar-muted.svg"
                } else {
                    "bar-sound.svg"
                },
                m.audio_on,
            ));
        if let Some(b) = m.battery {
            let mut battery = div().flex().items_center().gap(px(3.)).text_size(px(11.));
            if b.charging {
                battery = battery.child(div().w(px(4.)).h(px(8.)).rounded(px(1.)).bg(fg))
            }
            right = right.child(battery.child(format!("{}%", b.percent)));
        }
        let mut clock = self
            .button("bar-clock", Hit::Clock)
            .ml(px(4.))
            .pl(px(10.))
            .pr(px(6.))
            .border_l_1()
            .border_color(edge)
            .gap(px(5.));
        if wide {
            clock = clock.child(
                div()
                    .text_color(alpha(fg, 0.65))
                    .child(m.clock.date.clone()),
            );
        }
        right = right
            .child(self.icon("bar-cc", Hit::Display, "bar-display.svg", true))
            .child(clock.child(m.clock.time.clone()));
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
        let backdrop = self.backdrop;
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
            .px(px(16.))
            .gap(px(8.))
            .overflow_hidden()
            .border_b_1()
            .border_color(edge)
            .font_family("Segoe UI")
            .text_size(px(12.))
            .text_color(fg)
            .when(!self.backdrop, |s| s.bg(rgb(m.surface)))
            .child(div().flex_1().min_w_0().flex().child(menu))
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
                                let _ = events.send(if backdrop {
                                    Reply::BackdropFrame(hwnd)
                                } else {
                                    Reply::Frame(hwnd)
                                });
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}
