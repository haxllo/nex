//! Tao already decides when a full pass qualifies and when completion expires.
//! Deliver the latest state, not a backlog of commands, to the same GPUI loop
//! as the desktop. A pass may even be cancelled before that loop is ready.
mod window;

use crate::{
    config::PanelBackground,
    indexing_progress::FullPassSnapshot,
    overlay::{
        bar,
        gpui_acrylic::{self, Client, Surface},
        gpui_theme::{LauncherType, Theme, ThemeMode},
        model,
    },
};
use async_channel::{Receiver, Sender};
use gpui::{
    App, Bounds, Context, FontWeight, Render, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::{LazyLock, Mutex},
    time::Instant,
};
use tao::event_loop::EventLoopWindowTarget;
use windows_sys::Win32::Foundation::HWND;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Frame {
    pass: FullPassSnapshot,
    mode: ThemeMode,
    background: PanelBackground,
    policy: usize,
    done: bool,
}

impl Frame {
    fn with_style(self, background: PanelBackground, system: model::Theme, policy: usize) -> Self {
        Self {
            mode: ThemeMode::for_panel(background, system, None),
            background,
            policy,
            ..self
        }
    }

    fn themed(self, state: &model::SharedState) -> Self {
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        self.with_style(s.panel_background, s.theme, gpui_acrylic::revision())
    }
}

struct Mailbox {
    value: Mutex<Option<Frame>>,
    tx: Sender<()>,
    rx: Receiver<()>,
}

impl Mailbox {
    fn new() -> Self {
        let (tx, rx) = async_channel::bounded(1);
        Self { value: Mutex::new(None), tx, rx }
    }

    fn current(&self) -> Option<Frame> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, next: Option<Frame>) {
        let mut value = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if *value != next {
            *value = next;
            drop(value);
            self.wake();
        }
    }

    fn wake(&self) {
        let _ = self.tx.try_send(());
    }

    // Only the Tao owner writes. A late Update cannot reopen a closed window.
    fn advance(&self, pass: FullPassSnapshot, done: bool) {
        if let Some(frame) = self.current().filter(|f| !f.done) {
            self.set(Some(Frame { pass, done, ..frame }));
        }
    }
}

static MAIL: LazyLock<Mailbox> = LazyLock::new(Mailbox::new);

pub(crate) struct ProgressWindow;

impl ProgressWindow {
    pub(crate) fn build<T: 'static>(_: &EventLoopWindowTarget<T>) -> Result<Self, String> {
        bar::native::ensure_desktop_loop();
        Ok(Self)
    }

    pub(crate) fn show(&self, pass: FullPassSnapshot, state: &model::SharedState) {
        let initial = Frame {
            pass,
            mode: ThemeMode::Dark,
            background: PanelBackground::Black,
            policy: 0,
            done: false,
        };
        MAIL.set(Some(initial.themed(state)));
    }

    pub(crate) fn refresh_style(&self, state: &model::SharedState) {
        if let Some(frame) = MAIL.current() {
            MAIL.set(Some(frame.themed(state)));
        }
    }

    pub(crate) fn update(&self, pass: FullPassSnapshot) {
        MAIL.advance(pass, false);
    }

    pub(crate) fn finish(&self, pass: FullPassSnapshot) {
        MAIL.advance(pass, true);
    }

    pub(crate) fn hide(&self) {
        MAIL.set(None);
    }

    pub(crate) fn hwnd(&self) -> HWND {
        window::owner()
    }
}

impl Drop for ProgressWindow {
    fn drop(&mut self) {
        self.hide();
    }
}

/// Called once by the shared launcher or the anchored desktop loop. No window
/// or animation exists until Show. Never create a second GPUI application.
pub(crate) fn install(cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut popup: Option<WindowHandle<Progress>> = None;
        while MAIL.rx.recv().await.is_ok() {
            let Some(frame) = MAIL.current() else {
                if let Some(handle) = popup.take() {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                continue;
            };
            if popup.is_none() {
                let Some((handle, raw)) = cx.update(|cx| create(cx, frame)).ok().flatten() else {
                    crate::logging::warn("[nex] could not create GPUI indexing notice");
                    continue;
                };
                // Style, placement and display changes can synchronously deliver
                // WM_SIZE. Never hold a GPUI borrow or the mailbox lock here.
                if !window::prepare(raw) {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                    crate::logging::warn("[nex] indexing tool window unavailable");
                    continue;
                }
                popup = Some(handle);
            }
            let Some(handle) = popup else { continue };
            let applied = handle.update(cx, |view, _, cx| {
                if frame != view.frame {
                    view.apply(frame);
                    cx.notify();
                }
            });
            if applied.is_err() {
                popup = None;
                continue;
            }
            if MAIL.current() == Some(frame) && !window::place() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
                popup = None;
                crate::logging::warn("[nex] could not place GPUI indexing notice");
            }
        }
    })
    .detach();
}

fn create(cx: &mut App, frame: Frame) -> Option<(WindowHandle<Progress>, isize)> {
    let bounds = Bounds::centered(None, size(px(window::WIDTH), px(window::HEIGHT)), cx);
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: WindowKind::PopUp,
                show: false,
                focus: false,
                is_resizable: false,
                is_minimizable: false,
                is_movable: false,
                titlebar: Some(TitlebarOptions {
                    title: Some("Nex Indexing".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Progress::new(frame)),
        )
        .ok()?;
    let raw = handle
        .update(cx, |_, w, _| match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(win) => Some(win.hwnd.get()),
            _ => None,
        })
        .ok()
        .flatten()
        .unwrap_or(0);
    Some((handle, raw))
}

struct Progress {
    frame: Frame,
    surface: Surface,
    detail: SharedString,
    started: Instant,
    motion: bool,
}

impl Progress {
    fn new(frame: Frame) -> Self {
        Self {
            frame,
            surface: Surface::default(),
            detail: detail(frame.pass),
            started: Instant::now(),
            motion: crate::overlay::platform::animations_enabled(),
        }
    }

    fn apply(&mut self, frame: Frame) {
        if self.frame.done && !frame.done {
            self.started = Instant::now();
        }
        self.detail = detail(frame.pass);
        self.frame = frame;
    }
}

fn detail(pass: FullPassSnapshot) -> SharedString {
    let count = window::format_count(pass.discovered);
    let seconds = pass.elapsed_ms / 1_000;
    let unit = if pass.discovered == 1 { "file" } else { "files" };
    format!("{count} {unit} · {}:{:02}", seconds / 60, seconds % 60).into()
}

// Discovery has no known total. Sweep a 38% segment, never present a fake
// percentage derived from the unrelated write counter.
fn segment(width: f32, elapsed: f32, done: bool, motion: bool) -> (f32, f32) {
    if done {
        return (0., width);
    }
    if !motion {
        // A stationary marker signals activity without claiming a percentage.
        return (width * 0.31, width * 0.38);
    }
    let phase = (elapsed / 1.4).fract();
    let t = phase * phase * (3. - 2. * phase);
    let left = width * (1.38 * t - 0.38);
    (left, width * 0.38)
}

impl Client for Progress {
    const ROLE: &'static str = "Indexing";

    fn surface(&mut self) -> &mut Surface {
        &mut self.surface
    }

    fn layout(&self, window: &Window, raw: isize) -> gpui_acrylic::Layout {
        if window::owner() as isize != raw { return gpui_acrylic::Layout::Waiting; }
        gpui_acrylic::Layout::single(window, raw, 12)
    }

    fn style(&self) -> (PanelBackground, ThemeMode) {
        (self.frame.background, self.frame.mode)
    }
}

impl Render for Progress {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = Theme::for_mode(self.frame.mode);
        let live = self.draw_material(window, cx);
        let theme = if self.surface.clear_glass_live() {
            base.clear_glass()
        } else if live {
            base.desktop_acrylic()
        } else {
            base
        };
        let label = if self.frame.done {
            "Indexing complete"
        } else {
            if self.motion {
                window.request_animation_frame();
            }
            "Indexing your files"
        };
        let width = (f32::from(window.viewport_size().width) - 40.).max(0.);
        let (left, length) = segment(width, self.started.elapsed().as_secs_f32(), self.frame.done, self.motion);
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(12.))
            .px(px(20.))
            .rounded(px(12.)).overflow_hidden().bg(theme.panel_surface)
            .when(theme.label_plate.is_some(), |s| s.items_start())
            .font_family(LauncherType::family())
            .text_color(theme.text)
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when_some(theme.label_plate, |s, c| s.rounded(px(5.)).bg(c))
                    .child(label),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(3.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(theme.track)
                    .child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .left(px(left))
                            .w(px(length))
                            .h_full()
                            .rounded_full()
                            .bg(theme.text),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(theme.text_dim)
                    .when_some(theme.label_plate, |s, c| s.rounded(px(5.)).bg(c))
                    .child(self.detail.clone()),
            )
    }
}

#[cfg(test)]
mod gpui_indexing_progress_tests {
    use super::*;

    const PASS: FullPassSnapshot = FullPassSnapshot {
        discovered: 13_031,
        indexed: 9_821,
        elapsed_ms: 42_000,
    };
    const FRAME: Frame = Frame {
        pass: PASS,
        mode: ThemeMode::Dark,
        background: PanelBackground::Black,
        policy: 0,
        done: false,
    };

    #[test]
    fn gpui_notice_rethemes_in_place_without_restarting_completion() {
        let mail = Mailbox::new();
        mail.set(Some(FRAME));
        mail.advance(PASS, true);
        let done = mail.current().unwrap();
        let acrylic = done.with_style(PanelBackground::Acrylic, model::Theme::Dark, 0);
        assert_ne!(acrylic, done);
        let revised = acrylic.with_style(PanelBackground::Acrylic, model::Theme::Dark, 1);
        assert_ne!(revised, acrylic);
        mail.set(Some(revised));
        mail.advance(PASS, false);
        assert!(mail.current().unwrap().done);
        let white = revised.with_style(PanelBackground::White, model::Theme::Dark, 1);
        assert_eq!(white.mode, ThemeMode::Light);
        assert_eq!(white.pass, PASS);
    }

    #[test]
    fn cold_loop_observes_cancellation_not_a_stale_show_or_finish() {
        let mail = Mailbox::new();
        mail.set(Some(FRAME));
        mail.advance(PASS, true);
        mail.set(None);
        mail.advance(PASS, false);
        assert_eq!(mail.rx.try_recv(), Ok(()));
        assert!(mail.rx.is_empty());
        assert_eq!(mail.current(), None);
    }

    #[test]
    fn updates_coalesce_and_only_show_can_replace_completion() {
        let mail = Mailbox::new();
        mail.set(Some(FRAME));
        let last = FullPassSnapshot { discovered: 15_000, ..PASS };
        mail.advance(last, false);
        mail.advance(last, true);
        mail.advance(PASS, false);
        assert_eq!(mail.current(), Some(Frame { pass: last, done: true, ..FRAME }));
        assert_eq!(mail.rx.len(), 1);
        mail.set(Some(FRAME));
        assert_eq!(mail.current(), Some(FRAME));
    }

    #[test]
    fn detail_uses_discovery_not_indexing_and_does_not_round_up() {
        let preview = detail(PASS);
        assert!(preview.ends_with(" files · 0:42"));
        let next = detail(FullPassSnapshot { discovered: 1, elapsed_ms: 3_605_999, ..PASS });
        assert_eq!(next.to_string(), "1 file · 60:05");
        let (x, width) = segment(300., 0.7, false, true);
        assert!((x - 93.).abs() < 0.01 && (width - 114.).abs() < 0.01);
        assert_eq!(segment(300., 0.7, true, true), (0., 300.));
        assert_eq!(segment(300., 0.0, false, false), segment(300., 4.0, false, false));
    }
}
