//! The Nex dropdown has its own bounded GPUI window. Opening it is explicit:
//! the strip itself never activates, and pixels outside the menu still belong
//! to the underlying app. No browser, shell reservation or global key hook here.
use super::{
    Band, Events, Reply,
    menu_policy::{self, Rect},
    window as win,
};
use crate::overlay::{gpui_theme::LauncherType, tray};
use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow},
};

// Keep the identity of the foreground window that received input immediately
// before the strip click. Never resume a recycled HWND or steal focus on blur.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Foreground {
    hwnd: isize,
    thread: u32,
    process: u32,
}
impl Foreground {
    fn for_hwnd(hwnd: isize) -> Option<Self> {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd as _, &mut process) };
        (hwnd != 0 && process != 0 && thread != 0).then_some(Self {
            hwnd,
            thread,
            process,
        })
    }
    pub(super) fn current() -> Option<Self> {
        Self::for_hwnd(unsafe { GetForegroundWindow() as _ })
    }
    fn valid(self) -> bool {
        Self::for_hwnd(self.hwnd) == Some(self)
    }
}

#[derive(Clone)]
struct Entry {
    id: &'static str,
    label: String,
    separator: bool,
    checked: bool,
}
fn entries(game_mode: bool) -> Vec<Entry> {
    tray::menu_entries(game_mode)
        .into_iter()
        .filter(|r| r.on_bar)
        .map(|r| Entry {
            id: r.id,
            label: r.label,
            separator: r.separator_before,
            checked: r.checked,
        })
        .collect()
}

pub(super) fn allowed(id: &str, game_mode: bool) -> bool {
    tray::menu_entries(game_mode)
        .iter()
        .any(|r| r.on_bar && r.id == id)
}

struct Lifetime {
    token: usize,
    live: AtomicBool,
    hwnd: AtomicIsize,
}
impl Lifetime {
    fn revoke(&self) {
        self.live.store(false, Ordering::Release);
        win::withdraw(self.hwnd.load(Ordering::Acquire), self.token);
    }
}
pub(super) struct Lease {
    lifetime: Arc<Lifetime>,
    close: async_channel::Sender<()>,
    pub(super) due: Option<Instant>,
    previous: Option<Foreground>,
    palette: (u32, bool),
}
impl Lease {
    pub(super) fn changed(&self, model: &super::Model, game_mode: bool) -> bool {
        self.palette != (model.surface, game_mode)
    }
    pub(super) fn close_from_strip(self) {
        let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
        let restore = win::owned(hwnd, self.lifetime.token)
            && unsafe { GetForegroundWindow() as isize } == hwnd;
        let previous = self.previous;
        drop(self);
        if restore && let Some(previous) = previous.filter(|p| p.valid()) {
            unsafe {
                SetForegroundWindow(previous.hwnd as _);
            }
        }
    }

    pub(super) fn token(&self) -> usize {
        self.lifetime.token
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.lifetime.revoke();
        self.close.close();
    }
}

pub(super) struct Request {
    lifetime: Arc<Lifetime>,
    close: async_channel::Receiver<()>,
    band: Band,
    entries: Vec<Entry>,
    surface: u32,
    ink: u32,
    light: bool,
    events: Events,
    previous: Option<Foreground>,
}
pub(super) fn request(
    token: usize,
    strip_hwnd: isize,
    strip: Band,
    edge: i32,
    model: &super::Model,
    previous: Option<Foreground>,
    game_mode: bool,
    events: Events,
    now: Instant,
) -> Option<(Lease, Request)> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(
            MonitorFromWindow(strip_hwnd as _, MONITOR_DEFAULTTONEAREST),
            &mut info,
        ) == 0
        {
            return None;
        }
    }
    let work = info.rcWork;
    let rows = entries(game_mode);
    // Insets + header + rows, including section rules. If the work area is short
    // the list scrolls; the metric is never fed into ABM_SETPOS.
    let height =
        18 + 25 + rows.len() as i32 * 29 + rows.iter().filter(|r| r.separator).count() as i32 * 5;
    let r = menu_policy::place(
        Rect {
            x: strip.x,
            y: strip.y,
            w: strip.w,
            h: strip.h,
        },
        Rect {
            x: work.left,
            y: work.top,
            w: work.right.checked_sub(work.left)?,
            h: work.bottom.checked_sub(work.top)?,
        },
        edge,
        strip.dpi,
        height,
    )?;
    let lifetime = Arc::new(Lifetime {
        token,
        live: AtomicBool::new(true),
        hwnd: AtomicIsize::new(0),
    });
    let (tx, rx) = async_channel::bounded(1);
    Some((
        Lease {
            lifetime: lifetime.clone(),
            close: tx,
            due: Some(now + Duration::from_secs(3)),
            previous,
            palette: (model.surface, game_mode),
        },
        Request {
            lifetime,
            close: rx,
            band: Band {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                dpi: strip.dpi,
            },
            entries: rows,
            surface: model.surface,
            ink: model.ink,
            light: model.light_surface,
            events,
            previous,
        },
    ))
}

struct Menu {
    lifetime: Arc<Lifetime>,
    events: Events,
    band: Band,
    previous: Option<Foreground>,
    rows: Vec<Entry>,
    selected: Option<usize>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    surface: u32,
    ink: u32,
    light: bool,
    drawing: bool,
    presented: bool,
    done: bool,
}

impl Menu {
    fn finish(&mut self, choice: Option<&'static str>, restore: bool) {
        if self.done {
            return;
        }
        self.done = true;
        // Check before withdrawing the active popup (which can change foreground).
        let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
        let was_ours = win::owned(hwnd, self.lifetime.token)
            && unsafe { GetForegroundWindow() as isize } == hwnd;
        if self.lifetime.live.swap(false, Ordering::AcqRel) {
            win::withdraw(hwnd, self.lifetime.token);
            if restore
                && was_ours
                && let Some(previous) = self.previous.filter(|p| p.valid())
            {
                unsafe {
                    SetForegroundWindow(previous.hwnd as _);
                }
            }
            let _ = self
                .events
                .send(Reply::MenuDone(self.lifetime.token, choice));
        }
    }
    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.presented || e.keystroke.modifiers.modified() {
            return;
        }
        let n = self.rows.len();
        match e.keystroke.key.as_str() {
            "up" | "down" => {
                self.selected = menu_policy::step(self.selected, n, e.keystroke.key == "down")
            }
            "home" => self.selected = (n > 0).then_some(0),
            "end" => self.selected = n.checked_sub(1),
            "enter" | "space" if !e.is_held => {
                if let Some(id) = self.selected.and_then(|i| self.rows.get(i)).map(|r| r.id) {
                    self.finish(Some(id), true)
                }
            }
            "escape" => self.finish(None, true),
            _ => return,
        }
        if let Some(i) = self.selected {
            self.scroll.scroll_to_item(i)
        }
        cx.stop_propagation();
        cx.notify();
    }
}
impl Render for Menu {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hwnd = self.lifetime.hwnd.load(Ordering::Acquire);
        if !self.drawing
            && !self.done
            && win::owned(hwnd, self.lifetime.token)
            && super::render::viewport_matches(w, self.band)
            && win::placed(hwnd, self.band)
        {
            self.drawing = true;
            let weak = cx.weak_entity();
            w.on_next_frame(move |w, cx| {
                let _ = weak.update(cx, |v, cx| {
                    if v.done || !v.lifetime.live.load(Ordering::Acquire) {
                        return;
                    }
                    // Never open/steal focus *after* the user has switched apps.
                    if Foreground::current() != v.previous {
                        v.finish(None, false);
                        return;
                    }
                    if !win::owned(hwnd, v.lifetime.token)
                        || !super::render::viewport_matches(w, v.band)
                        || !win::placed(hwnd, v.band)
                        || !win::cloak(hwnd, false)
                    {
                        let _ = v.events.send(Reply::MenuFailed(v.lifetime.token));
                        return;
                    }
                    w.focus(&v.focus);
                    // Unlike clicking the strip, explicitly opening a menu transfers
                    // keyboard input to that menu until Escape/selection/outside click.
                    if unsafe { SetForegroundWindow(hwnd as _) } == 0
                        && unsafe { GetForegroundWindow() as isize } != hwnd
                    {
                        // Refused keyboard focus is not a working menu. A
                        // later open must go through a healthy presenter.
                        if Foreground::current() == v.previous {
                            let _ = v.events.send(Reply::MenuFailed(v.lifetime.token));
                        } else {
                            v.finish(None, false);
                        }
                        return;
                    }
                    v.presented = true;
                    crate::logging::info("[nex][bar] native Nex dropdown presented");
                    let _ = v.events.send(Reply::MenuReady(v.lifetime.token));
                    cx.notify();
                });
            });
            w.request_animation_frame();
            win::finish_paint(hwnd);
        }
        let ink = rgb(self.ink);
        let hover = if self.light { 0xe6e8eb } else { 0x34363b };
        let mut list = div()
            .id("nex-menu-rows")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        for (i, r) in self.rows.iter().enumerate() {
            let id = r.id;
            let mut section = div();
            if r.separator {
                section = section.child(
                    div()
                        .h(px(5.))
                        .pt(px(2.))
                        .child(div().h(px(1.)).bg(rgb(if self.light {
                            0xdddee0
                        } else {
                            0x383a3d
                        }))),
                );
            }
            let row = div()
                .id(id)
                .h(px(29.))
                .px(px(8.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .when(self.selected == Some(i), |s| s.bg(rgb(hover)))
                .hover(move |s| s.bg(rgb(hover)))
                .on_click(cx.listener(move |v, _, _, _| {
                    if v.presented {
                        v.finish(Some(id), true)
                    }
                }))
                .child(r.label.clone())
                .when(r.checked, |s| s.child("✓"));
            list = list.child(section.child(row));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.))
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .bg(rgb(self.surface))
            .text_color(ink)
            .font_family(LauncherType::FAMILY)
            .text_size(px(13.))
            .child(
                div()
                    .h(px(25.))
                    .flex_none()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Nex"),
            )
            .child(list)
    }
}

pub(super) fn open(req: Request, cx: &mut App) {
    if !req.lifetime.live.load(Ordering::Acquire) {
        return;
    }
    let scale = req.band.dpi as f32 / 96.;
    let r = req.band;
    let bounds = Bounds::new(
        point(px(r.x as f32 / scale), px(r.y as f32 / scale)),
        size(px(r.w as f32 / scale), px(r.h as f32 / scale)),
    );
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            focus: false,
            show: false,
            is_resizable: false,
            titlebar: None,
            ..Default::default()
        },
        |w, cx| {
            cx.new(|cx| {
                cx.observe_window_activation(w, |v: &mut Menu, w, _| {
                    if v.presented && !w.is_window_active() {
                        v.finish(None, false)
                    }
                })
                .detach();
                Menu {
                    lifetime: req.lifetime.clone(),
                    events: req.events.clone(),
                    band: r,
                    previous: req.previous,
                    rows: req.entries,
                    selected: None,
                    focus: cx.focus_handle(),
                    scroll: ScrollHandle::new(),
                    surface: req.surface,
                    ink: req.ink,
                    light: req.light,
                    drawing: false,
                    presented: false,
                    done: false,
                }
            })
        },
    );
    let Ok(handle) = opened else {
        let _ = req.events.send(Reply::MenuFailed(req.lifetime.token));
        return;
    };
    let prepared = handle
        .update(cx, |v, w, cx| {
            let hwnd = match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd.get(),
                _ => return None,
            };
            win::prepare_popup(hwnd, v.lifetime.token, r).ok()?;
            v.lifetime.hwnd.store(hwnd, Ordering::Release);
            if !v.lifetime.live.load(Ordering::Acquire) {
                win::withdraw(hwnd, v.lifetime.token);
                return None;
            }
            // Give the actual top-level popup its own DWM-antialiased outline,
            // rather than intersecting a rounded WebView with a one-bit GDI region.
            use windows_sys::Win32::Graphics::Dwm::{
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
            };
            unsafe {
                DwmSetWindowAttribute(
                    hwnd as _,
                    DWMWA_WINDOW_CORNER_PREFERENCE as _,
                    &DWMWCP_ROUND as *const _ as _,
                    4,
                )
            };
            cx.notify();
            Some(hwnd)
        })
        .ok()
        .flatten();
    let Some(hwnd) = prepared else {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
        let _ = req.events.send(Reply::MenuFailed(req.lifetime.token));
        return;
    };
    win::sync_client_size(hwnd, r);
    win::finish_paint(hwnd);
    cx.spawn(async move |cx| {
        let _ = req.close.recv().await;
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    })
    .detach();
}

#[cfg(test)]
mod gpui_native_menu_tests {
    use super::{allowed, entries, tray};
    use crate::overlay::model::OverlayEvent;
    #[test]
    fn nex_popup_uses_the_real_safe_settings_entry_and_never_routes_an_unlisted_id() {
        let rows = entries(false);
        assert_eq!(
            rows.len(),
            tray::menu_entries(false)
                .into_iter()
                .filter(|r| r.on_bar)
                .count()
        );
        assert!(!allowed("open", false) && !allowed("not-a-real-row", true));
        let settings = rows.iter().find(|r| r.id == "settings").unwrap();
        assert!(allowed(settings.id, false));
        let (tx, rx) = crossbeam_channel::unbounded();
        super::super::super::dispatch_bar_action(
            &tx,
            super::super::BarAction::Menu(settings.id.into()),
        );
        assert!(matches!(rx.try_recv(), Ok(OverlayEvent::OpenSettings)));
        assert!(rx.try_recv().is_err());
        assert!(
            entries(true)
                .iter()
                .find(|r| r.id == "game-mode")
                .unwrap()
                .checked
        );
    }
}
