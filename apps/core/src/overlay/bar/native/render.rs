//! GPUI painter and input only. Popup commands and machine actions stay with the owner.
pub(super) mod appearance;
mod center;
use super::{Control, Events, Hit, Model, Prepare, Reply, acrylic::Face, window as win};
use crate::overlay::{gpui_chrome::glyph, gpui_theme::LauncherType};
use appearance::{CONTROL, HOVER, PRESSED, RADIUS, Tones};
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

// Request tabular figures from the installed UI face with the "tnum" feature
// as the WebView clock. Share the descriptor instead of allocating it each tick.
static STATUS_FONT: LazyLock<Font> = LazyLock::new(|| Font {
    features: FontFeatures(Arc::new(vec![("tnum".into(), 1)])),
    ..font(LauncherType::family())
});

struct Strip {
    face: Face,
    model: Model,
    band: win::Band,
    hwnd: isize,
    token: usize,
    alive: Arc<AtomicBool>,
    events: Events,
    first: Rc<Cell<FirstFrame>>,
    resynced: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstFrame {
    Waiting,
    Drawing,
    Reported,
}

pub(super) fn viewport_matches(window: &Window, band: win::Band) -> bool {
    let viewport = window.viewport_size();
    let scale = window.scale_factor();
    let pixels = |n: Pixels| (f32::from(n) * scale).round() as i32;
    (
        pixels(viewport.width),
        pixels(viewport.height),
        (scale * 96.).round() as u32,
    ) == (band.w, band.h, band.dpi)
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
                face: Face::Solid,
                band: p.band,
                token: p.token,
                hwnd: 0,
                model: p.model,
                alive: p.alive.clone(),
                events: p.events.clone(),
                first: Rc::new(Cell::new(FirstFrame::Waiting)),
                resynced: false,
            })
        },
    ) else {
        crate::logging::warn("[nex][bar] GPUI could not create its native window");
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
                    "[nex][bar] GPUI could not prepare the exact native band: {reason}"
                ));
                return false;
            }
            v.hwnd = hwnd;
            // The HWND is still cloaked. Keep the first frame opaque unless
            // Windows has accepted the material on this exact renderer.
            v.face = v.face.prepare(hwnd, v.model.material, "strip");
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
            let msg = match msg {
                Control::OpenMenu(request) => {
                    let _ = cx.update(|cx| super::menu::open(request, cx));
                    continue;
                }
                other => other,
            };
            let Ok(redraw) = handle.update(cx, |v, w, cx| {
                match msg {
                    Control::Model(m) => {
                        if v.model.material != m.material {
                            v.face = Face::Replacing(m.material);
                        }
                        v.model = m;
                        cx.notify();
                    }
                    Control::OpenMenu(_) => unreachable!("handled outside window update"),
                    Control::Ping => {
                        if v.first.get() == FirstFrame::Reported
                            && (!viewport_matches(w, v.band)
                                || !win::owned(v.hwnd, v.token)
                                || !win::placed(v.hwnd, v.band))
                        {
                            let _ = p.events.send(Reply::LostViewport);
                            return None;
                        }
                        if v.face == Face::Acrylic && !v.model.material.confirmed(v.hwnd) {
                            // Re-negotiate over a solid frame without giving
                            // up the shell edge or opening a fallback renderer.
                            v.face = Face::Replacing(v.model.material);
                            cx.notify();
                        }
                        let _ = p.events.send(Reply::Pong(std::time::Instant::now()));
                        if v.first.get() != FirstFrame::Reported {
                            // A cloaked window need not receive display ticks just
                            // because the view was invalidated.
                            w.refresh();
                        }
                    }
                }
                if v.first.get() == FirstFrame::Reported
                    || v.model.clock.time.is_empty()
                    || !win::owned(v.hwnd, v.token)
                    || !win::placed(v.hwnd, v.band)
                {
                    return None;
                }
                let sync = !viewport_matches(w, v.band) && !v.resynced;
                if sync {
                    v.resynced = true;
                    crate::logging::info(&format!(
                        "[nex][bar] syncing first GPUI viewport {:?} at {}× scale to {:?}",
                        w.viewport_size(),
                        w.scale_factor(),
                        v.band,
                    ));
                }
                Some((v.hwnd, v.band, sync))
            }) else {
                break;
            };
            if let Some((hwnd, band, sync)) = redraw {
                // Queue outside the GPUI update. The size message, if needed,
                // refreshes GPUI's cached client dimensions before WM_PAINT.
                if sync {
                    win::sync_client_size(hwnd, band);
                }
                win::finish_paint(hwnd);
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
        // the viewport keeps popup placement independent of the monitor scale.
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
                    let _ = tx.send(Reply::Hit(
                        hit,
                        edge.get(),
                        hit.native_menu()
                            .then(super::menu::Foreground::current)
                            .flatten(),
                    ));
                }
            });
        if !hit.native_menu() {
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
}
impl Render for Strip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Face::Replacing(next) = self.face {
            // A live theme switch must present solid pixels *before* removing
            // or retinting DWM behind the previous transparent swap chain.
            let weak = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |v, cx| {
                    if v.face == Face::Replacing(next)
                        && v.alive.load(Ordering::Acquire)
                        && win::owned(v.hwnd, v.token)
                        && win::placed(v.hwnd, v.band)
                    {
                        v.face = v.face.prepare(v.hwnd, next, "strip");
                        cx.notify();
                    }
                });
            });
            window.request_animation_frame();
            win::finish_paint(self.hwnd);
        }
        // Like the native dock, acknowledge only on a subsequent platform
        // frame. Startup may be cloaked, so explicitly queue that next turn.
        if self.first.get() == FirstFrame::Waiting
            && self.alive.load(Ordering::Acquire)
            && !self.model.clock.time.is_empty()
            && viewport_matches(window, self.band)
            && win::owned(self.hwnd, self.token)
            && win::placed(self.hwnd, self.band)
        {
            self.first.set(FirstFrame::Drawing);
            let first = self.first.clone();
            let alive = self.alive.clone();
            let events = self.events.clone();
            let (hwnd, token, band) = (self.hwnd, self.token, self.band);
            window.on_next_frame(move |window, _| {
                if !alive.load(Ordering::Acquire) {
                    return;
                }
                if viewport_matches(window, band)
                    && win::owned(hwnd, token)
                    && win::placed(hwnd, band)
                {
                    if events
                        .send(Reply::Frame(hwnd, std::time::Instant::now()))
                        .is_ok()
                    {
                        first.set(FirstFrame::Reported);
                    }
                } else {
                    first.set(FirstFrame::Waiting);
                }
            });
            window.request_animation_frame();
            win::finish_paint(self.hwnd);
        }
        self.center_strip()
    }
}
