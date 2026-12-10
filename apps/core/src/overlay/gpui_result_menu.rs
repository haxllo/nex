//! Keyboard/mouse surface for the captured result. The panel remains focused;
//! the menu intercepts navigation but never owns or edits the query.
use super::*;
use crate::overlay::result_context::{ResultAction, ResultActionRequest};
use gpui::{MouseUpEvent, ScrollHandle};

#[derive(Clone)]
pub(super) struct ResultMenu {
    request: ResultActionRequest,
    anchor: Point<Pixels>,
    actions: Vec<ResultAction>,
    active: Option<usize>,
    scroll: ScrollHandle,
}

const ROW: f32 = 30.0;
const EDGE: f32 = 8.0;
const PAD: f32 = 5.0;

fn menu_origin(pointer: f32, viewport: f32, extent: f32) -> f32 {
    let pad = EDGE.min((viewport - extent).max(0.0) / 2.0);
    let after = pointer + EDGE;
    let preferred = if after + extent <= viewport - EDGE {
        after
    } else {
        pointer - EDGE - extent
    };
    preferred.clamp(pad, (viewport - extent - pad).max(pad))
}

impl PanelSpike {
    pub(super) fn result_menu_opener(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
        let revision = self.rows_revision;
        let query = self.query.clone();
        cx.listener(move |this, event: &MouseUpEvent, window, cx| {
            if this.search.read(cx).is_composing()
                || this.search.read(cx).content().as_ref() != query.as_ref()
                || this.bento_view
            {
                return;
            }
            let pinned = this
                .rows
                .get(index)
                .and_then(|row| row.pin.as_ref())
                .is_some_and(|pin| pin.pinned);
            let (actions, uninstall_revision) = {
                let Ok(state) = this.state.lock() else { return };
                if !state.gpui_snapshot_is_current(revision, &query) {
                    return;
                }
                let Some(row) = state.result_context(index) else {
                    return;
                };
                let actions = row
                    .actions()
                    .map(|action| {
                        if pinned && action == ResultAction::Pin {
                            ResultAction::Unpin
                        } else {
                            action
                        }
                    })
                    .collect();
                (actions, row.uninstall_revision())
            };
            this.result_menu = Some(ResultMenu {
                request: ResultActionRequest {
                    index,
                    rows_revision: revision,
                    query: query.clone(),
                    action: ResultAction::Open,
                    uninstall_revision,
                },
                actions,
                active: None,
                anchor: event.position,
                scroll: ScrollHandle::new(),
            });
            window.focus(&this.search.read(cx).focus_handle(cx));
            cx.stop_propagation();
            window.prevent_default();
            cx.notify();
        })
    }

    fn perform_menu_action(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(menu) = self.result_menu.take()
            && !self.search.read(cx).is_composing()
            && self.search.read(cx).content().as_ref() == menu.request.query.as_ref()
            && let Some(&action) = menu.actions.get(index)
        {
            let _ = self
                .events
                .send(OverlayEvent::ResultAction(ResultActionRequest {
                    action,
                    ..menu.request
                }));
        }
        cx.notify();
    }

    pub(super) fn handle_result_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        // Closing a menu or returning from the player must not deliver the
        // same held key to the newly visible surface (e.g. Enter confirming
        // Uninstall, Escape hiding the launcher, or Tab reopening the player).
        if event.is_held
            && self.consumed_surface_key == Some(key)
            && !event.keystroke.modifiers.modified()
            && !self.search.read(cx).is_composing()
        {
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if !event.is_held {
            self.consumed_surface_key = None;
        }
        if self.result_menu.is_none() {
            return false;
        }
        if self.search.read(cx).is_composing() || event.keystroke.modifiers.modified() {
            self.result_menu = None;
            cx.notify();
            return false;
        }
        let Some(menu) = self.result_menu.as_mut() else {
            return false;
        };
        match key {
            "escape" | "tab" => {
                self.consumed_surface_key =
                    Some(if key == "escape" { "escape" } else { "tab" });
                self.result_menu = None;
            }
            "up" | "down" => {
                let len = menu.actions.len();
                let active = match (menu.active, key) {
                    (None, "up") => len - 1,
                    (None, _) => 0,
                    (Some(i), "up") => (i + len - 1) % len,
                    (Some(i), _) => (i + 1) % len,
                };
                menu.active = Some(active);
                menu.scroll.scroll_to_item(active);
            }
            "enter" | "space" => {
                if !event.is_held
                    && let Some(index) = menu.active
                {
                    self.consumed_surface_key =
                        Some(if key == "enter" { "enter" } else { "space" });
                    self.perform_menu_action(index, cx);
                }
            }
            _ => {
                self.result_menu = None;
                cx.notify();
                return false;
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(super) fn prune_result_menu(&mut self) {
        if self.result_menu.as_ref().is_some_and(|menu| {
            self.bento_view
                || menu.request.rows_revision != self.rows_revision
                || menu.request.query != self.query
        }) {
            self.result_menu = None;
        }
    }

    pub(super) fn render_result_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.result_menu.as_ref()?;
        let theme = self.theme;
        let viewport = window.viewport_size();
        let width = 200.0_f32.min((f32::from(viewport.width) - 2.0 * EDGE).max(1.0));
        let height = (menu.actions.len() as f32 * ROW + 2.0 * PAD)
            .min((f32::from(viewport.height) - 2.0 * EDGE).max(1.0));
        let x = menu_origin(menu.anchor.x.into(), viewport.width.into(), width);
        let y = menu_origin(menu.anchor.y.into(), viewport.height.into(), height);
        // Sibling hitboxes: dismiss on release, not press, so an outside
        // click can't fall through to and activate an underlying result.
        let mut backdrop = div().absolute().inset_0().occlude();
        backdrop.interactivity().on_any_mouse_up(cx.listener(
            |this, _: &MouseUpEvent, window, cx| {
                this.result_menu = None;
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
            },
        ));
        let popup = div()
            .id("search-result-menu")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .h(px(height))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .occlude()
            .p(px(PAD))
            .rounded(theme.r_lg)
            .bg(theme.bg_raised)
            .shadow_lg()
            .children(
                menu.actions
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(index, action)| {
                        div()
                            .id(("result-menu-action", index))
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .h(px(ROW))
                            .px(px(10.0))
                            .rounded(theme.r_sm)
                            .text_size(px(12.5))
                            .text_color(if action == ResultAction::Uninstall {
                                theme.danger
                            } else {
                                theme.text
                            })
                            .when(menu.active == Some(index), |el| el.bg(theme.sel))
                            .hover(move |el| el.bg(theme.sel))
                            .cursor_pointer()
                            .child(action.label())
                            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                window.prevent_default();
                                this.perform_menu_action(index, cx);
                            }))
                    }),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(popup)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::menu_origin;
    #[test]
    fn gpui_context_menu_fits_at_corners_and_on_short_panels() {
        assert_eq!(menu_origin(20.0, 760.0, 200.0), 28.0);
        assert_eq!(menu_origin(750.0, 760.0, 200.0), 542.0);
        assert_eq!(menu_origin(40.0, 80.0, 64.0), 8.0);
        assert_eq!(menu_origin(2.0, 4.0, 1.0), 1.5);
    }
}
