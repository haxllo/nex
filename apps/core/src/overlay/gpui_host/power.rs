//! Native Power surface. It renders a host snapshot and sends typed intents;
//! it has neither an OS action nor an unconditional "confirmed" event.
use super::*;
use crate::overlay::power_menu::{Action, Intent, Page, Snapshot};
use gpui::{Animation, AnimationExt, ClickEvent, FontWeight, MouseButton, rgb};

const POWER_ENTRANCE: Duration = Duration::from_millis(110);
const POWER_ENTRANCE_MIN_OPACITY: f32 = 0.88;

fn animate_power_entrance(
    visible: bool,
    was_open: bool,
    keyboard: bool,
    next: Page,
    animations_enabled: impl FnOnce() -> bool,
) -> bool {
    visible && !was_open && !keyboard && next == Page::Choices && animations_enabled()
}

fn power_entrance_opacity(progress: f32) -> f32 {
    let remaining = 1.0 - progress.clamp(0.0, 1.0);
    1.0 - (1.0 - POWER_ENTRANCE_MIN_OPACITY) * remaining.powi(3)
}

impl PanelSpike {
    pub(super) fn power_open(&self) -> bool {
        self.power_snapshot.is_some_and(|s| s.page != Page::Closed)
    }

    pub(super) fn sync_power(
        &mut self,
        visible: bool,
        next: Option<Snapshot>,
        cx: &mut Context<Self>,
    ) {
        if self.power_snapshot == next {
            return;
        }
        let was_open = self.power_open();
        self.power_animate = animate_power_entrance(
            visible,
            was_open,
            self.power_keyboard,
            next.map_or(Page::Closed, |snapshot| snapshot.page),
            crate::overlay::platform::animations_enabled,
        );
        self.power_snapshot = next;
        self.power_choice = next.map_or(0, |s| s.page.initial_choice());
        self.restore_power_focus = visible && was_open && !self.power_open();
        if !was_open && self.power_open() {
            // Host-validated Power owns the surface, even if a rapid input
            // landed on the old search frame while the request was in flight.
            self.close_notes(cx);
            self.result_menu = None;
            self.pointer_active = false;
            self.probe_on_render = false;
            self.pointer_probe = None;
        }
        cx.notify();
    }

    pub(super) fn power_button(&self, snapshot: Snapshot, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        div()
            .id("native-power-button")
            .size(px(30.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.r_md)
            .cursor_pointer()
            .when_some(theme.label_plate, |s, c| s.bg(c))
            .hover(|s| s.bg(theme.control_hover(theme.hover)))
            .active(|s| s.bg(theme.control_press()))
            .tooltip(tooltip(theme, "Power options (Alt+P)"))
            .child(glyph("power-button.svg", 15., theme.text_faint))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.standard_click() && event.click_count() == 1 {
                    this.power_keyboard = false;
                    this.send_power(snapshot, Intent::Open);
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    fn send_power(&self, snapshot: Snapshot, intent: Intent) {
        let _ = self.events.send(OverlayEvent::GpuiPower(snapshot, intent));
    }

    pub(super) fn power_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = event.keystroke.modifiers;
        if event.keystroke.key == "p"
            && mods.alt
            && !mods.control
            && !mods.shift
            && !mods.platform
            && !event.is_held
            && !self.search.read(cx).is_composing()
            && let Some(s) = self.power_snapshot
            && s.page == Page::Closed
        {
            self.power_keyboard = true;
            self.send_power(s, Intent::Open);
            window.prevent_default();
            cx.stop_propagation();
            true
        } else {
            false
        }
    }

    fn power_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.power_snapshot else { return };
        let n = s.page.entries();
        if n == 0 {
            return;
        }
        // Keyboard navigation and the confirmation focus must never wait on paint.
        self.power_animate = false;
        let key = &event.keystroke;
        if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform {
            match key.key.as_str() {
                "left" | "up" => {
                    self.power_keyboard = true;
                    self.power_choice = (self.power_choice + n - 1) % n;
                }
                "right" | "down" | "tab" => {
                    self.power_keyboard = true;
                    self.power_choice = (self.power_choice
                        + if key.key == "tab" && key.modifiers.shift {
                            n - 1
                        } else {
                            1
                        })
                        % n;
                }
                "escape" if !event.is_held => {
                    self.consumed_surface_key = Some("escape");
                    self.send_power(s, Intent::Back);
                }
                "enter" | "space" if !event.is_held => {
                    self.consumed_surface_key =
                        Some(if key.key == "enter" { "enter" } else { "space" });
                    if let Some(intent) = s.page.at(self.power_choice) {
                        self.send_power(s, intent);
                    }
                }
                _ => {}
            }
        }
        // Includes repeats and typing. No key may fall through to a hidden search result.
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn power_tile(
        &self,
        s: Snapshot,
        index: usize,
        action: Option<Action>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let confirm = matches!(s.page, Page::Confirm(_));
        let back = action.is_none() && !confirm;
        let intent = s.page.at(index).expect("only rendered choices");
        let dark = t.mode == ThemeMode::Dark;
        let (label, icon, color) = match action {
            Some(Action::Lock) => (
                "Lock",
                "power-lock.svg",
                rgb(if dark { 0x8ab4f8 } else { 0x2f63d6 }),
            ),
            Some(Action::SignOut) => (
                "Log out",
                "power-signout.svg",
                rgb(if dark { 0xf2b66d } else { 0xb26a00 }),
            ),
            Some(Action::Sleep) => (
                "Sleep",
                "power-sleep.svg",
                rgb(if dark { 0xb9a3f5 } else { 0x7650d8 }),
            ),
            Some(Action::Restart) => (
                "Restart",
                "power-restart.svg",
                rgb(if dark { 0x7dd3a0 } else { 0x1f8a4c }),
            ),
            Some(Action::Shutdown) => (
                "Shut down",
                "power-shutdown.svg",
                rgb(if dark { 0xf28b82 } else { 0xd23b3b }),
            ),
            None if back => ("Back", "power-back.svg", t.text_faint),
            None => ("Cancel", "power-cancel.svg", t.text_faint),
        };
        let focus = self.power_keyboard && self.power_choice == index;
        // Scope IDs to the painted phase. A press begun on a choice cannot finish
        // on the confirmation card created in its place.
        let scope: SharedString = format!("power-{}-{}", s.show, s.revision).into();
        let tile = div()
            .id((scope, index))
            .group("power-tile")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .border_1()
            .border_color(if focus {
                t.focus
            } else {
                gpui::rgba(0x00000000)
            })
            .rounded(if back { t.r_md } else { t.r_xl })
            .when_some(t.label_plate, |s, c| s.bg(c))
            .hover(|s| s.bg(t.control_hover(t.hover)))
            .active(|s| s.bg(t.control_press()))
            .when(back, |b| {
                b.size(px(34.))
                    .mt(px(16.))
                    .child(glyph(icon, 18., color))
                    .tooltip(tooltip(t, label))
            })
            .when(!back, |b| {
                b.w_full()
                    .max_w(px(96.))
                    .pt(px(10.))
                    .pb(px(12.))
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(46.))
                            .flex_shrink_0()
                            .rounded_full()
                            .border_1()
                            .border_color(t.sel_border)
                            .bg(t.kbd_bg)
                            .group_hover("power-tile", move |s| {
                                s.bg(gpui::Rgba { a: 0.14, ..color })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(glyph(
                                if confirm && action.is_some() {
                                    "power-shutdown.svg"
                                } else {
                                    icon
                                },
                                22.,
                                if confirm { t.text_faint } else { color },
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_dim)
                            .group_hover("power-tile", move |s| s.text_color(t.text))
                            .child(label),
                    )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.standard_click() && event.click_count() == 1 {
                    this.power_keyboard = false;
                    this.power_animate = false;
                    this.send_power(s, intent);
                    cx.notify();
                }
                cx.stop_propagation();
            }));
        div()
            .flex()
            .justify_center()
            .when(back, |d| d.w(px(40.)).flex_shrink_0())
            .when(!back && !confirm, |d| d.flex_1().min_w(px(0.)))
            .when(confirm, |d| d.w(px(96.)))
            .child(tile)
            .into_any_element()
    }

    pub(super) fn render_power(&self, s: Snapshot, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let confirm = matches!(s.page, Page::Confirm(_));
        let mut panel = self
            .panel_root()
            .id("gpui-power-panel")
            .flex()
            .flex_col()
            .font_family(LauncherType::family())
            .px(px(15.))
            .pt(px(33.))
            .pb(px(29.))
            .track_focus(&self.power_focus)
            .capture_key_down(cx.listener(Self::power_key))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.send_power(s, Intent::Back);
                cx.stop_propagation();
            }));
        let mut row = div()
            .w_full()
            .flex()
            .justify_center()
            .items_start()
            .gap(px(if confirm { 14. } else { 6. }));
        match s.page {
            Page::Choices => {
                row = row.child(self.power_tile(s, 0, None, cx));
                for (i, action) in Action::ALL.into_iter().enumerate() {
                    row = row.child(self.power_tile(s, i + 1, Some(action), cx));
                }
            }
            Page::Confirm(action) => {
                panel = panel.child(
                    div()
                        .w_full()
                        .text_center()
                        .pb(px(16.))
                        .text_color(t.text)
                        .text_size(px(13.))
                        .line_height(px(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .flex().justify_center()
                        .child(div().when_some(t.label_plate, |s, c| s.rounded(t.r_sm).bg(c))
                            .child(format!("{} now?", action.label()))),
                );
                row = row
                    .child(self.power_tile(s, 0, Some(action), cx))
                    .child(self.power_tile(s, 1, None, cx));
            }
            Page::Closed => unreachable!(),
        }
        // Animate paint only. The row and all interactive tiles have their
        // final geometry and visible labels on the first frame.
        let row = if self.power_animate && !self.power_keyboard && s.page == Page::Choices {
            row.with_animation(
                (SharedString::from(format!("power-entrance-{}-{}", s.show, s.revision)), 0usize),
                Animation::new(POWER_ENTRANCE),
                |row, progress| row.opacity(power_entrance_opacity(progress)),
            )
            .into_any_element()
        } else {
            row.into_any_element()
        };
        panel.child(row).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_entrance_only_animates_pointer_opened_choices_if_windows_allows_it() {
        assert!(animate_power_entrance(true, false, false, Page::Choices, || true));
        assert!(!animate_power_entrance(true, false, false, Page::Choices, || false));
        for (visible, was_open, keyboard, page) in [
            (false, false, false, Page::Choices),
            (true, true, false, Page::Choices),
            (true, false, true, Page::Choices),
            (true, false, false, Page::Confirm(Action::Restart)),
            (true, false, false, Page::Closed),
        ] {
            assert!(!animate_power_entrance(visible, was_open, keyboard, page, || {
                panic!("don't read animation preferences if no animation is eligible")
            }));
        }
    }

    #[test]
    fn power_entrance_starts_visible_and_finishes_at_full_opacity() {
        assert!((power_entrance_opacity(0.0) - POWER_ENTRANCE_MIN_OPACITY).abs() < f32::EPSILON);
        assert!(power_entrance_opacity(0.5) > POWER_ENTRANCE_MIN_OPACITY);
        assert_eq!(power_entrance_opacity(1.0), 1.0);
    }
}
