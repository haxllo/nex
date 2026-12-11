use super::super::{CachedIcon, IconCache, LauncherType, Theme, ThemeMode, tooltip};
use super::{Event, Frame, Proxy, model, send};
use crate::dock_snapshot::{DockAction, DockGroup, DockTarget};
use gpui::{
    AnyElement, Context, Div, MouseButton, SharedString, Stateful, Window, div, img, prelude::*, px,
};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Group(DockTarget),
    Open(DockTarget),
    Close(DockTarget),
}

pub(super) struct Dock {
    proxy: Proxy,
    cache: Arc<IconCache>,
    icons: HashMap<String, CachedIcon>,
    frame: Frame,
    menu: Option<String>,
    press: model::Press<Control>,
    announced: Option<(u32, i32, i32)>,
}
impl Dock {
    pub(super) fn new(proxy: Proxy, cache: Arc<IconCache>) -> Self {
        Self {
            proxy,
            cache,
            icons: HashMap::new(),
            frame: Frame::default(),
            menu: None,
            press: Default::default(),
            announced: None,
        }
    }
    pub(super) fn update(&mut self, f: Frame, cx: &mut Context<Self>) -> (usize, usize) {
        if self.frame.epoch != f.epoch {
            self.menu = None;
            self.press = Default::default();
            self.announced = None;
        }
        let groups = f.snapshot.as_ref().map_or(&[][..], |s| s.groups.as_slice());
        if !groups.iter().any(|g| Some(&g.path) == self.menu.as_ref()) {
            self.menu = None;
        }
        if self.frame.foreground_revision != f.foreground_revision {
            self.announced = None;
        }
        let same_images = match (&self.frame.snapshot, &f.snapshot) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_images {
            self.announced = None;
            let mut old = std::mem::take(&mut self.icons);
            for group in groups {
                if let Some(bytes) = self.cache.peek_png_bytes(&group.path) {
                    let icon = if old.get(&group.path).is_some_and(|i| i.matches(&bytes)) {
                        old.remove(&group.path).unwrap()
                    } else {
                        CachedIcon::new(&bytes)
                    };
                    self.icons.insert(group.path.clone(), icon);
                }
            }
            for (_, icon) in old {
                icon.release(cx);
            }
        }
        let count = groups.len();
        let rows = groups
            .iter()
            .find(|g| Some(&g.path) == self.menu.as_ref())
            .map_or(0, |g| g.windows.len());
        self.frame = f;
        cx.notify();
        (count, rows)
    }
    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        for (_, icon) in self.icons.drain() {
            icon.release(cx)
        }
    }
    fn choose(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.menu != path {
            self.menu = path;
            super::wake_if_open();
            cx.notify();
        }
    }
    fn button(
        &self,
        node: Stateful<Div>,
        button: MouseButton,
        control: Control,
        action: DockAction,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let epoch = self.frame.epoch;
        let code = if button == MouseButton::Middle { 1 } else { 0 };
        node.on_mouse_down(
            button,
            cx.listener(move |this, _, _, cx| {
                if super::granted(epoch) {
                    this.press.start(epoch, code, control);
                }
                cx.stop_propagation();
            }),
        )
        .on_mouse_up(
            button,
            cx.listener(move |this, _, _, cx| {
                if this.press.finish(epoch, code, &control) && super::granted(epoch) {
                    let target = match control {
                        Control::Group(t) | Control::Open(t) | Control::Close(t) => t,
                    };
                    send(&this.proxy, Event::Action(epoch, target, action));
                    this.choose(None, cx);
                }
                cx.stop_propagation();
            }),
        )
        .on_mouse_up_out(
            button,
            cx.listener(move |this, _, _, _| {
                // Other controls also receive this notification. Cancel only the
                // exact press that started on this one, not the release next door.
                this.press.cancel_if(epoch, code, &control);
            }),
        )
    }
    fn is_active(&self, target: DockTarget) -> bool {
        model::is_foreground(
            self.frame.foreground,
            model::WindowOwner(target.hwnd, target.pid, target.thread),
        )
    }
    fn slot(&self, g: &DockGroup, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(first) = g
            .windows
            .iter()
            .find(|win| self.is_active(win.target))
            .or_else(|| g.windows.first())
        else {
            return div().into_any_element();
        };
        let target = first.target;
        let active = self.is_active(target);
        let count = g.windows.len();
        let hover_path = g.path.clone();
        let right_path = g.path.clone();
        let mut slot = div()
            .id(SharedString::from(format!("dock:{}", g.path)))
            .relative()
            .flex_none()
            .size(px(model::BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded(t.r_md)
            .cursor_pointer()
            .hover(|s| s.bg(t.hover))
            .when(active, |s| s.bg(t.hover))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over {
                    this.choose((count > 1).then(|| hover_path.clone()), cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    if super::granted(this.frame.epoch) {
                        this.choose(Some(right_path.clone()), cx)
                    }
                    cx.stop_propagation();
                }),
            );
        slot = self.button(
            slot,
            MouseButton::Left,
            Control::Group(target),
            DockAction::Activate,
            cx,
        );
        slot = self.button(
            slot,
            MouseButton::Middle,
            Control::Group(target),
            DockAction::Minimize,
            cx,
        );
        if let Some(icon) = self.icons.get(&g.path) {
            slot = slot.child(img(icon.image.clone()).size(px(model::ART)));
        } else {
            slot = slot.child(
                div().text_size(px(13.)).child(
                    g.app
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                ),
            );
        }
        if active {
            slot = slot.child(
                div()
                    .absolute()
                    .bottom(px(1.))
                    .left(px(18.))
                    .size(px(4.))
                    .rounded_full()
                    .bg(t.text),
            );
        }
        if count > 1 {
            slot = slot.child(
                div()
                    .absolute()
                    .top(px(1.))
                    .right(px(1.))
                    .min_w(px(12.))
                    .h(px(12.))
                    .px(px(2.))
                    .rounded_full()
                    .bg(t.accent)
                    .text_color(t.accent_fg)
                    .text_size(px(8.))
                    .line_height(px(12.))
                    .text_center()
                    .child(count.to_string()),
            );
        } else {
            slot = slot.tooltip(tooltip(t, first.title.clone()));
        }
        slot.into_any_element()
    }
    fn chooser(&self, g: &DockGroup, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div()
            .id("native-dock-choices")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for w in &g.windows {
            let target = w.target;
            let open = div()
                .id(SharedString::from(format!(
                    "open:{}:{}",
                    target.hwnd, target.generation
                )))
                .min_w_0()
                .flex_1()
                .truncate()
                .h_full()
                .px(px(6.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .when(self.is_active(target), |s| s.font_weight(gpui::FontWeight::SEMIBOLD))
                .child(w.title.clone());
            let close = div()
                .id(SharedString::from(format!(
                    "close:{}:{}",
                    target.hwnd, target.generation
                )))
                .size(px(18.))
                .line_height(px(18.))
                .text_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover).text_color(t.text))
                .child("×")
                .tooltip(tooltip(t, "Close window"));
            rows = rows.child(
                div()
                    .flex()
                    .flex_none()
                    .w_full()
                    .h(px(model::ROW))
                    .line_height(px(model::ROW))
                    .items_center()
                    .gap(px(2.))
                    .child(self.button(
                        open,
                        MouseButton::Left,
                        Control::Open(target),
                        DockAction::Activate,
                        cx,
                    ))
                    .child(self.button(
                        close,
                        MouseButton::Left,
                        Control::Close(target),
                        DockAction::Close,
                        cx,
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p(px(4.))
            .text_size(px(11.))
            .child(
                div()
                    .text_size(px(9.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .h(px(model::HEADER))
                    .flex_none()
                    .px(px(6.))
                    .text_color(t.text_dim)
                    .truncate()
                    .child(g.app.to_uppercase()),
            )
            .child(rows)
            .into_any_element()
    }
}
impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::for_mode(self.frame.mode.unwrap_or(ThemeMode::Dark));
        let epoch = self.frame.epoch;
        // This callback is registered DURING draw. The next display tick can
        // acknowledge this scene only after the current draw/present turn.
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let raw = super::HWND_NATIVE.load(Ordering::Acquire);
        let width = (f32::from(viewport.width) * scale).round() as i32;
        let height = (f32::from(viewport.height) * scale).round() as i32;
        let key = (epoch, width, height);
        if !super::granted(epoch)
            && self.announced != Some(key)
            && model::may_ack(
                epoch,
                super::DESIRED.load(Ordering::Acquire),
                super::PLACED.load(Ordering::Acquire),
                self.frame.snapshot.is_some(),
                || super::hwnd::matches_view(raw, width, height),
            )
            && let Some(snapshot) = self.frame.snapshot.clone()
        {
            self.announced = Some(key);
            let proxy = self.proxy.clone();
            let foreground_revision = self.frame.foreground_revision;
            window.on_next_frame(move |_, _| {
                if super::owns(epoch) {
                    send(
                        &proxy,
                        Event::Painted(super::FrameReceipt {
                            epoch,
                            viewport: (width, height),
                            snapshot,
                            foreground_revision,
                        }),
                    );
                }
            });
            window.request_animation_frame();
        }
        let groups = self
            .frame
            .snapshot
            .as_ref()
            .map_or(&[][..], |s| s.groups.as_slice());
        let mut root = div()
            .id("native-dock")
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .font_family(LauncherType::FAMILY)
            .text_color(t.text)
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !*over {
                    this.choose(None, cx)
                }
            }));
        if let Some(g) = groups.iter().find(|g| Some(&g.path) == self.menu.as_ref()) {
            root = root.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_1()
                    .rounded(t.r_md)
                    .bg(t.bg_raised)
                    .border_1()
                    .border_color(t.border)
                    .child(self.chooser(g, t, cx)),
            );
        }
        let items = div()
            .id("native-dock-icons")
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .items_center()
            .gap(px(model::GAP))
            .children(
                groups
                    .iter()
                    .map(|g| self.slot(g, t, cx))
                    .collect::<Vec<_>>(),
            );
        let strip = div()
            .w(px(model::size(groups.len(), 0, f32::MAX, f32::MAX).0))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .max_w_full()
            .h(px(model::STRIP))
            .px(px(10.))
            .rounded(t.r_md)
            .border_1()
            .border_color(t.border)
            .bg(t.bg_raised)
            .when_else(
                groups.is_empty(),
                |s| {
                    s.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text_dim)
                            .child("No running apps"),
                    )
                },
                |s| s.child(items),
            );
        root.child(div().w_full().flex().justify_center().child(strip))
    }
}
