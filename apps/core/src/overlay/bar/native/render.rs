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
    backdrop: bool,
    model: Model,
    band: win::Band,
    hwnd: isize,
    token: usize,
    alive: Arc<AtomicBool>,
    events: Events,
    first: Rc<Cell<FirstFrame>>,
    resynced: bool,
    overflowed: Rc<Cell<bool>>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstFrame {
    Waiting,
    Drawing,
    Reported,
}

fn viewport_matches(window: &Window, band: win::Band) -> bool {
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
                first: Rc::new(Cell::new(FirstFrame::Waiting)),
                resynced: false,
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
            if p.material == super::StripMaterial::LiquidGlass && !win::gpui_alpha(hwnd) {
                let _ = p.events.send(Reply::BackdropUnavailable);
                return false;
            }
            if let super::StripMaterial::SystemAcrylic { dark } = p.material
                && !win::prepare_acrylic(hwnd, dark)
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
            let Ok(redraw) = handle.update(cx, |v, w, cx| {
                match msg {
                    Control::Model(m) => {
                        v.model = m;
                        cx.notify();
                    }
                    Control::ShowBackdrop if p.material.transparent() && !v.backdrop => {
                        v.backdrop = true;
                        v.first.set(FirstFrame::Waiting);
                        cx.notify();
                    }
                    Control::ShowBackdrop => {}
                    Control::Ping => {
                        let _ = p.events.send(Reply::Pong);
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
/// Named actions are always text; the optional second string communicates
/// state, never a second command or click target.
struct MenuTitle<'a> {
    id: &'static str,
    hit: Hit,
    label: &'static str,
    detail: Option<&'a str>,
}

fn menu_titles(
    muted: bool,
    update: Option<&str>,
    show_version: bool,
) -> impl Iterator<Item = MenuTitle<'_>> {
    [
        MenuTitle {
            id: "bar-search",
            hit: Hit::Search,
            label: "Search",
            detail: None,
        },
        MenuTitle {
            id: "bar-sound",
            hit: Hit::Sound,
            label: "Sound",
            detail: muted.then_some("Muted"),
        },
        MenuTitle {
            id: "bar-cc",
            hit: Hit::Display,
            label: "Display",
            detail: None,
        },
    ]
    .into_iter()
    .chain(update.map(move |version| MenuTitle {
        id: "bar-update",
        hit: Hit::Update,
        label: "Update",
        detail: show_version.then_some(version),
    }))
}

impl Render for Strip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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
            let backdrop = self.backdrop;
            window.on_next_frame(move |window, _| {
                if !alive.load(Ordering::Acquire) {
                    return;
                }
                if viewport_matches(window, band)
                    && win::owned(hwnd, token)
                    && win::placed(hwnd, band)
                {
                    if events
                        .send(if backdrop {
                            Reply::BackdropFrame(hwnd)
                        } else {
                            Reply::Frame(hwnd)
                        })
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
        let mut left = div()
            .flex()
            .flex_none()
            .items_center()
            .whitespace_nowrap()
            .child(brand);
        for menu in menu_titles(m.muted, m.update.as_deref(), layout.version) {
            let title = self
                .button(menu.id, menu.hit)
                .px(px(8.))
                .gap(px(5.))
                .font_weight(FontWeight::MEDIUM)
                .child(menu.label)
                .when_some(menu.detail, |button, detail| {
                    button.child(
                        div()
                            .max_w(px(80.))
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(alpha(fg, tones.secondary))
                            .child(detail.to_owned()),
                    )
                });
            left = left.child(title);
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
                StatusInk::from_connected(m.network),
            ))
            .child(self.icon(
                "bar-bluetooth",
                Hit::Bluetooth,
                "bar-bluetooth.svg",
                StatusInk::from_connected(m.bluetooth),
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
            .when(!self.backdrop, |s| s.bg(rgb(m.surface)))
            .child(left)
            .child(div().flex_1().min_w_0())
            .child(right)
    }
}

#[cfg(test)]
mod gpui_menu_title_tests {
    use super::{Hit, menu_titles};

    #[test]
    fn state_changes_details_not_menu_names_or_routes() {
        for muted in [false, true] {
            for update in [None, Some("4.2")] {
                for wide in [false, true] {
                    let rows: Vec<_> = menu_titles(muted, update, wide)
                        .map(|menu| (menu.hit, menu.label, menu.detail))
                        .collect();
                    assert_eq!(
                        &rows[..3],
                        &[
                            (Hit::Search, "Search", None),
                            (Hit::Sound, "Sound", muted.then_some("Muted")),
                            (Hit::Display, "Display", None),
                        ]
                    );
                    assert_eq!(
                        rows.get(3).copied(),
                        update.map(|v| (Hit::Update, "Update", wide.then_some(v)))
                    );
                    assert_eq!(rows.len(), if update.is_some() { 4 } else { 3 });
                }
            }
        }
    }
}
