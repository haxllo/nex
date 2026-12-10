//! Unlike #list, release notes use a non-fading standard thin scrollbar.
use gpui::{
    Bounds, DispatchPhase, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ScrollHandle, canvas, fill, point, prelude::*, px, size,
};
use std::{cell::Cell, rc::Rc};
const WIDTH: f32 = 10.;

pub(super) fn rail(
    scroll: ScrollHandle,
    grab: Rc<Cell<Option<f32>>>,
    color: gpui::Rgba,
) -> impl IntoElement {
    let measure = scroll.clone();
    canvas(
        move |bounds, window, _| {
            let extent = f32::from(measure.max_offset().height);
            let viewport = f32::from(bounds.size.height);
            if extent <= 0. || viewport <= 0. {
                return None;
            }
            let thumb =
                (viewport * viewport / (viewport + extent)).clamp(20f32.min(viewport), viewport);
            let travel = viewport - thumb;
            let top = (-f32::from(measure.offset().y) / extent).clamp(0., 1.) * travel;
            Some((
                extent,
                top,
                thumb,
                travel,
                window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll),
            ))
        },
        move |bounds, measured, window, _| {
            let Some((extent, top, thumb, travel, hit)) = measured else {
                grab.set(None);
                return;
            };
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(bounds.left() + px(2.), bounds.top() + px(top + 2.)),
                        size(px(WIDTH - 4.), px((thumb - 4.).max(1.))),
                    ),
                    color,
                )
                .corner_radii(px(3.)),
            );
            let down = grab.clone();
            let click_scroll = scroll.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.button != MouseButton::Left
                    || !hit.is_hovered(window)
                {
                    return;
                }
                let y = f32::from(event.position.y - bounds.top());
                if (top..=top + thumb).contains(&y) {
                    down.set(Some(y - top));
                } else {
                    let d = if y < top {
                        bounds.size.height
                    } else {
                        -bounds.size.height
                    };
                    let off = click_scroll.offset();
                    click_scroll.set_offset(point(off.x, (off.y + d).clamp(px(-extent), px(0.))));
                    window.refresh();
                }
                window.prevent_default();
                cx.stop_propagation();
            });
            let drag = grab.clone();
            let moving = scroll.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if let Some(offset) = drag.get() {
                    if event.pressed_button != Some(MouseButton::Left) {
                        drag.set(None);
                    } else if travel > 0. {
                        let percent = ((f32::from(event.position.y - bounds.top()) - offset)
                            / travel)
                            .clamp(0., 1.);
                        moving.set_offset(point(px(0.), px(-percent * extent)));
                        window.refresh();
                    }
                    cx.stop_propagation();
                }
            });
            let up = grab.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && up.take().is_some()
                {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .bottom_0()
    .right_0()
    .w(px(WIDTH))
}
