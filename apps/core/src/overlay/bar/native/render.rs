//! GPUI painter and input only. Popup commands and machine actions stay with the owner.
pub(super) mod appearance;
mod center;
use super::{Control, Events, Hit, Model, Prepare, Reply, acrylic::Material, window as win};
use crate::config::PanelBackground;
use crate::overlay::{gpui_acrylic::{Client, Layout, Surface}, gpui_theme::ThemeMode};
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
    status_hover: Option<(Hit, gpui::Task<()>)>,
    status_hit: Option<Hit>,
    surface: Surface,
    glass_policy: Option<(isize, usize, bool)>,
    wallpaper_active: bool,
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
                status_hover: None,
                status_hit: None,
                surface: Surface::default(),
                glass_policy: None,
                wallpaper_active: false,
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
                        if m.open.is_some() {
                            v.status_hover = None;
                            v.status_hit = None;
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
    fn button(&self, id: &'static str, hit: Hit, cx: &mut Context<Self>) -> Stateful<Div> {
        let tx = self.events.clone();
        let live = self.alive.clone();
        let ink = rgb(self.model.ink);
        // Mouse positions jitter across a wide menu title. Measure the actual
        // button edge instead, including on keyboard clicks. Normalizing it to
        // the viewport keeps popup placement independent of the monitor scale.
        let edge = Rc::new(Cell::new(0_i32));
        let painted = edge.clone();
        let open = self.model.open == Some(hit);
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
            .when(open, |s| s.bg(alpha(ink, PRESSED)))
            .when(!open, |s| s.hover(move |s| s.bg(alpha(ink, HOVER))))
            .active(move |s| s.bg(alpha(ink, PRESSED)))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if !*over {
                    if this.status_hover.as_ref().is_some_and(|(id, _)| *id == hit) {
                        this.status_hover = None;
                        this.status_hit = None;
                        cx.notify();
                    }
                } else if this.model.open.is_none() && hit != Hit::Search {
                    this.status_hit = None;
                    let task = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
                        let _ = this.update(cx, |strip, cx| {
                            if strip.model.open.is_none() && strip.alive.load(Ordering::Acquire)
                                && strip.status_hover.as_ref().is_some_and(|(id, _)| *id == hit)
                            {
                                strip.status_hit = Some(hit);
                                cx.notify();
                            }
                        });
                    });
                    this.status_hover = Some((hit, task));
                }
            }))
            // Keep button clicks from bubbling to the strip surface, which
            // dismisses an open dropdown on a background click.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
impl Client for Strip {
    const ROLE: &'static str = "AppBar";

    fn surface(&mut self) -> &mut Surface { &mut self.surface }
    fn style(&self) -> (PanelBackground, ThemeMode) {
        let mode = if self.model.light_surface { ThemeMode::Light } else { ThemeMode::Dark };
        match self.model.material {
            // Glass strip gets a real frosted Desktop Acrylic body, capture-free;
            // the popups still use the live lens or their own Acrylic fallback.
            Material::Glass { .. } => (PanelBackground::Acrylic, mode),
            material => material.style(self.model.light_surface),
        }
    }
    fn material_policy(&self) -> usize { super::acrylic::revision() }
    fn layout(&self, window: &Window, raw: isize) -> Layout {
        if raw != self.hwnd || !self.alive.load(Ordering::Acquire) || !win::owned(raw, self.token)
            || !viewport_matches(window, self.band)
        {
            return Layout::Waiting;
        }
        Layout::single(window, raw, 0)
    }
}

impl Render for Strip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draw_acrylic(window, cx);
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
        // Only the menu-bar tint can reveal the desktop. Do not consult Windows
        // policy on every clock / audio paint or while a past lower tree retires.
        let wallpaper = if let super::acrylic::Material::Glass { settings } = self.model.material {
            if !self.glass_policy.is_some_and(|(hwnd, revision, _)| (hwnd, revision) == (self.hwnd, settings)) {
                let reason = super::acrylic_refusal(self.hwnd);
                let allowed = reason.is_none();
                self.glass_policy = Some((self.hwnd, settings, allowed));
                if self.hwnd != 0 {
                    crate::logging::info(&format!(
                        "[gpui] AppBar Glass strip: {}",
                        reason.unwrap_or("wallpaper tint eligible (no capture)"),
                    ));
                }
            }
            self.glass_policy.is_some_and(|(_, _, allowed)| allowed)
        } else { false };
        let wallpaper = wallpaper && !self.surface.live() && !self.surface.has_layer();
        if wallpaper != self.wallpaper_active {
            // A premultiplied top-tree swapchain alone is not proof that the
            // top-level window beneath it is transparent. Activate only the
            // transparent (not blurred) native window style for this strip.
            window.set_background_appearance(if wallpaper {
                WindowBackgroundAppearance::Transparent
            } else { WindowBackgroundAppearance::Opaque });
            self.wallpaper_active = wallpaper;
        }
        self.center_strip(wallpaper, cx)
    }
}
