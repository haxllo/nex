use super::super::{CachedIcon, LauncherType, Theme, ThemeMode, tooltip};
use super::{Event, Frame, Proxy, model, send};
use crate::config::PanelBackground;
use crate::overlay::gpui_acrylic::{Client, Layout, Surface};
use crate::dock_snapshot::{DockAction, DockGroup, DockTarget};
use gpui::{
    AnyElement, Context, Div, MouseButton, SharedString, Stateful, Task, Window, div, img,
    prelude::*, px,
};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Library,
    Group(DockTarget),
    Open(DockTarget),
    Close(DockTarget),
}

pub(super) struct Dock {
    proxy: Proxy,
    icons: HashMap<String, CachedIcon>,
    frame: Frame,
    surface: Surface,
    menu: Option<String>,
    menu_explicit: bool,
    picker_id: u64,
    pointer_watch: Option<Task<()>>,
    press: model::Press<Control>,
    announced: Option<(u32, i32, i32)>,
}
impl Dock {
    pub(super) fn new(proxy: Proxy) -> Self {
        Self {
            proxy,
            icons: HashMap::new(),
            frame: Frame::default(),
            surface: Surface::default(),
            menu: None,
            menu_explicit: false,
            picker_id: 0,
            pointer_watch: None,
            press: Default::default(),
            announced: None,
        }
    }
    pub(super) fn update(&mut self, f: Frame, cx: &mut Context<Self>) -> (usize, usize) {
        if self.frame.style_revision != f.style_revision {
            self.announced = None;
        }
        let new_epoch = self.frame.epoch != f.epoch;
        let new_foreground = self.frame.foreground_revision != f.foreground_revision;
        let clicked_outside = model::picker_should_dismiss(
            self.picker_id,
            super::DISMISSED_PICKER.load(Ordering::Acquire),
        );
        if new_epoch || new_foreground || clicked_outside {
            self.clear_picker();
            self.press = Default::default();
            self.announced = None;
        }
        let groups = f.snapshot.as_ref().map_or(&[][..], |s| s.groups.as_slice());
        if self
            .menu
            .as_ref()
            .is_some_and(|path| !groups.iter().any(|g| &g.path == path))
        {
            self.clear_picker();
            self.press = Default::default();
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
                if let Some(bytes) = &group.artwork {
                    let icon = if old.get(&group.path).is_some_and(|i| i.matches(bytes)) {
                        old.remove(&group.path).unwrap()
                    } else {
                        CachedIcon::new(bytes)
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
        self.clear_picker();
        for (_, icon) in self.icons.drain() {
            icon.release(cx)
        }
    }
    fn clear_picker(&mut self) {
        super::forget_picker(std::mem::take(&mut self.picker_id));
        self.menu = None;
        self.menu_explicit = false;
        self.pointer_watch = None;
    }
    fn choose(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.menu == path {
            return;
        }
        if path.is_none() {
            self.clear_picker();
        } else {
            self.menu = path;
            self.picker_id = super::new_picker();
            if !self.menu_explicit && self.pointer_watch.is_none() {
                let epoch = self.frame.epoch;
                self.pointer_watch = Some(cx.spawn(async move |this, cx| {
                    let mut exit = model::PickerExit::default();
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                        let keep = this
                            .update(cx, |dock, cx| {
                                if dock.frame.epoch != epoch || dock.menu.is_none() {
                                    return false;
                                }
                                let inside = super::hwnd::pointer_inside(
                                    super::HWND_NATIVE.load(Ordering::Acquire),
                                );
                                if !super::granted(epoch)
                                    || exit.expired(std::time::Instant::now(), inside)
                                {
                                    dock.choose(None, cx);
                                    return false;
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }));
            }
        }
        super::wake_if_open();
        cx.notify();
    }
    fn button(
        &self,
        node: Stateful<Div>,
        button: MouseButton,
        control: Control,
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
                    let event = match control {
                        Control::Library => Event::Library(epoch),
                        Control::Group(t) => Event::Action(
                            epoch,
                            t,
                            if code == 1 {
                                DockAction::Minimize
                            } else {
                                DockAction::Activate
                            },
                        ),
                        Control::Open(t) => Event::Action(epoch, t, DockAction::Activate),
                        Control::Close(t) => Event::Action(epoch, t, DockAction::Close),
                    };
                    send(&this.proxy, event);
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
    fn library(&self, t: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let library = div()
            .id("native-dock-all-apps")
            .flex_none()
            .size(px(model::LIBRARY))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .bg(t.label_plate.unwrap_or(t.hover))
            .hover(|s| s.bg(t.control_hover(t.hover_strong)))
            .active(|s| s.bg(t.control_press()))
            .cursor_pointer()
            .tooltip(tooltip(t, "All apps"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children((0..2).map(|_| {
                        div().flex().gap(px(2.)).children(
                            (0..2).map(|_| div().size(px(6.)).rounded(px(1.5)).bg(t.text)),
                        )
                    })),
            );
        self.button(library, MouseButton::Left, Control::Library, cx)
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
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(t.hover_strong))
            .active(|s| s.bg(t.pressed))
            .when(active, |s| s.bg(t.hover))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if *over && !this.menu_explicit {
                    this.choose((count > 1).then(|| hover_path.clone()), cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    if super::granted(this.frame.epoch) {
                        if this.menu_explicit && this.menu.as_ref() == Some(&right_path) {
                            this.choose(None, cx);
                        } else {
                            this.menu_explicit = true;
                            this.pointer_watch = None;
                            this.choose(Some(right_path.clone()), cx);
                        }
                    }
                    cx.stop_propagation();
                }),
            );
        slot = self.button(slot, MouseButton::Left, Control::Group(target), cx);
        slot = self.button(slot, MouseButton::Middle, Control::Group(target), cx);
        if let Some(icon) = self.icons.get(&g.path) {
            slot = slot.child(img(icon.image.clone()).size(px(model::ART)));
        } else {
            slot = slot.child(
                div().text_size(px(13.)).when_some(t.label_plate, |s, c| s.rounded(t.r_sm).bg(c)).child(
                    g.app
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                ),
            );
        }
        // Shape as well as color distinguishes focused from merely running.
        slot = slot.child(
            div()
                .absolute()
                .bottom(px(2.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(if active { 12. } else { 4. }))
                        .h(px(3.))
                        .rounded_full()
                        .bg(if active { t.text } else { t.text_dim }),
                ),
        );
        if count > 1 {
            slot = slot.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .right(px(0.))
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .rounded_full()
                    .bg(t.accent)
                    .text_color(t.accent_fg)
                    .text_size(px(9.))
                    .line_height(px(14.))
                    .text_center()
                    .child(if count > 99 {
                        "99+".into()
                    } else {
                        count.to_string()
                    }),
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
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.hover_strong))
                .active(|s| s.bg(t.pressed))
                .when(self.is_active(target), |s| s.bg(t.hover))
                .child(
                    div().size(px(4.)).flex_none().rounded_full()
                        .when(self.is_active(target), |dot| dot.bg(t.accent)),
                )
                .child(div().min_w_0().flex_1().truncate()
                    .child(crate::overlay::gpui_widgets::glass_caption(t, w.title.clone())));
            let close = div()
                .id(SharedString::from(format!(
                    "close:{}:{}",
                    target.hwnd, target.generation
                )))
                .size(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.text_dim)
                .when_some(t.label_plate, |s, c| s.bg(c))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.control_hover(t.hover_strong)).text_color(t.text))
                .active(|s| s.bg(t.control_press()).text_color(t.text))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .line_height(px(16.))
                        .text_center()
                        .text_size(px(16.))
                        .child("×"),
                )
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
                    .child(self.button(open, MouseButton::Left, Control::Open(target), cx))
                    .child(self.button(close, MouseButton::Left, Control::Close(target), cx)),
            );
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p(px(model::PICKER_PADDING / 2.))
            .text_size(px(12.))
            .child(
                div()
                    .h(px(model::HEADER))
                    .when_some(t.label_plate, |s, c| s.rounded(px(6.)).bg(c))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(g.app.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(t.text_dim)
                            .child(if g.windows.len() == 1 {
                                "1 window".into()
                            } else {
                                format!("{} windows", g.windows.len())
                            }),
                    ),
            )
            .child(rows)
            .into_any_element()
    }
}
impl Client for Dock {
    const ROLE: &'static str = "Dock";

    fn surface(&mut self) -> &mut Surface {
        &mut self.surface
    }

    fn layout(&self, window: &Window, raw: isize) -> Layout {
        super::hwnd::acrylic_layout(window, raw)
    }

    fn style(&self) -> (PanelBackground, ThemeMode) {
        (
            self.frame.background.unwrap_or(PanelBackground::Black),
            self.frame.mode.unwrap_or(ThemeMode::Dark),
        )
    }
}

// The strip and chooser share one window, one receipt and one fill. Their
// gap is excluded from the HWND, never covered with the backdrop.
fn appearance(base: Theme, live: bool) -> (Theme, gpui::Rgba) {
    if live {
        let theme = base.desktop_acrylic();
        (theme, theme.panel_surface)
    } else {
        (base, solid_surface(base))
    }
}

fn solid_surface(theme: Theme) -> gpui::Rgba {
    gpui::Rgba { a: 1., ..theme.bg_raised }
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = Theme::for_mode(self.frame.mode.unwrap_or(ThemeMode::Dark));
        let live = self.draw_material(window, cx);
        let (t, fill) = if self.surface.clear_glass_live() {
            let glass = base.clear_glass();
            (glass, glass.panel_surface)
        } else {
            appearance(base, live)
        };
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
            let style_revision = self.frame.style_revision;
            window.on_next_frame(move |_, _| {
                if super::owns(epoch) {
                    send(
                        &proxy,
                        Event::Painted(super::FrameReceipt {
                            epoch,
                            viewport: (width, height),
                            snapshot,
                            foreground_revision,
                            style_revision,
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
            .font_family(LauncherType::family())
            .text_color(t.text);
        if let Some(g) = groups.iter().find(|g| Some(&g.path) == self.menu.as_ref()) {
            root = root.child(
                div()
                    .w_full()
                    .mb(px(
                        model::PICKER_GAP.min((f32::from(viewport.height) - model::STRIP).max(0.))
                    ))
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_1()
                    .rounded(px(model::RADIUS))
                    .bg(fill)
                    .border_1()
                    .border_color(t.border)
                    .child(self.chooser(g, t, cx)),
            );
        }
        let items = div()
            .id("native-dock-icons")
            .flex_1()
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
        // Mirror the physical HWND region; flex centering can land on
        // a different half pixel when the chooser widens the viewport.
        let strip_px = ((model::strip_width(groups.len()) * scale).round() as i32).min(width);
        let strip_left = model::strip_offset_px(width, strip_px);
        let strip = div()
            .id("native-dock-strip")
            .w(px(strip_px as f32 / scale))
            .ml(px(strip_left as f32 / scale))
            .flex()
            .items_center()
            .flex_none()
            .max_w_full()
            .h(px(model::STRIP))
            .px(px(model::PAD))
            .rounded(px(model::RADIUS))
            .border_1()
            .border_color(t.border)
            .bg(fill)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.choose(None, cx)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| this.choose(None, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.choose(None, cx)),
            )
            .child(self.library(t, cx))
            .child(
                div()
                    .flex_none()
                    .mx(px(model::SEPARATOR_GAP))
                    .w(px(1.))
                    .h(px(22.))
                    .bg(t.divider),
            )
            .when_else(
                groups.is_empty(),
                |s| {
                    s.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.text_dim)
                            .child(crate::overlay::gpui_widgets::glass_caption(t, "No running apps")),
                    )
                },
                |s| s.child(items),
            );
        root.child(div().w_full().flex().child(strip))
    }
}

#[cfg(test)]
mod gpui_dock_surface_tests {
    use super::*;

    #[test]
    fn strip_and_chooser_use_only_the_verified_backdrop_or_opaque_fallback() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut theme = Theme::for_mode(mode);
            let expected = theme.bg_raised;
            theme.bg_raised.a = 0.;
            assert_eq!(appearance(theme, false).1, expected);
            let (live, fill) = appearance(theme, true);
            assert_eq!(fill, live.panel_surface);
            assert_eq!(fill.a, 0.);
        }
    }
}
