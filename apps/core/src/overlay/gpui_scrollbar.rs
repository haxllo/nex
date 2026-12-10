//! Scrollbar for the launcher's existing variable-height virtual list. Never
//! measure/render every row to get a thumb: every result band has a fixed DIP
//! height. GPUI's pixel scrollbar helpers only count items measured so far.

use std::time::Instant;

use gpui::{
    AppContext, Bounds, Context, DispatchPhase, Entity, HitboxBehavior, IntoElement, ListOffset,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba,
    Styled, Task, canvas, fill, point, px, size,
};

mod geometry;
use geometry::{Bands, IDLE, INSET, Track, idle_opacity};

const RAIL_WIDTH: f32 = 8.;
pub(super) struct ResultsScrollbar {
    list: ListState,
    bands: Bands,
    grab: Option<f32>,
    last_active: Option<Instant>,
    rail_pointer: Option<Point<Pixels>>,
    timer: Option<Task<()>>,
    animate: bool,
}

impl ResultsScrollbar {
    pub(super) fn new(list: ListState) -> Self {
        Self {
            list,
            bands: Bands::default(),
            grab: None,
            last_active: None,
            rail_pointer: None,
            timer: None,
            animate: super::platform::animations_enabled(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.grab = None;
        self.rail_pointer = None;
        self.last_active = None;
        self.timer = None;
    }

    pub(super) fn prepare_show(&mut self) {
        self.reset();
        self.animate = super::platform::animations_enabled();
    }

    pub(super) fn set_bands(&mut self, heights: impl Iterator<Item = f32>, padding: f32) {
        if self.grab.is_some() {
            self.reset();
        }
        self.bands = Bands::new(heights, padding);
    }

    pub(super) fn is_active(&self) -> bool {
        self.last_active.is_some() || self.grab.is_some()
    }

    pub(super) fn note_viewport_activity(&mut self, cx: &mut Context<Self>) {
        if self.track().is_some() {
            self.activity(cx);
        }
    }

    fn track(&self) -> Option<Track> {
        let offset = self.list.logical_scroll_top();
        self.bands.track(
            f32::from(self.list.viewport_bounds().size.height),
            offset.item_ix,
            f32::from(offset.offset_in_item),
        )
    }

    fn scroll_to(&self, y: f32) {
        let (item_ix, offset) = self.bands.offset(y);
        self.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(offset),
        });
    }

    fn opacity(&self, now: Instant) -> f32 {
        if self.grab.is_some() {
            return 1.;
        }
        let Some(last) = self.last_active else {
            return 0.;
        };
        idle_opacity(now.saturating_duration_since(last), self.animate)
    }

    /// At most one pending idle task. During sustained scrolling move only
    /// the deadline; don't spawn a timer or request a redraw per mouse pixel.
    pub(super) fn activity(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let repaint = self.opacity(now) < 1.;
        self.last_active = Some(now);
        if repaint {
            cx.notify();
        }
        if self.timer.is_some() || self.grab.is_some() {
            return;
        }
        self.timer = Some(cx.spawn(async move |this, cx| {
            let mut delay = IDLE;
            loop {
                cx.background_executor().timer(delay).await;
                let Ok(Some(remaining)) = this.update(cx, |bar, cx| {
                    let remaining = bar.last_active.map(|at| IDLE.saturating_sub(at.elapsed()));
                    if let Some(remaining) = remaining
                        && !remaining.is_zero()
                    {
                        return Some(remaining);
                    }
                    bar.timer = None;
                    cx.notify();
                    None
                }) else {
                    break;
                };
                delay = remaining;
            }
        }));
    }

    pub(super) fn element(bar: Entity<Self>, color: Rgba) -> impl IntoElement {
        let measure = bar.clone();
        canvas(
            move |bounds, window, cx| {
                let Some(track) = measure.read(cx).track() else {
                    // Resizing can eliminate overflow before the drag's mouse-up.
                    // Its capture handlers are about to disappear with the rail.
                    if measure.read(cx).is_active() {
                        measure.update(cx, |bar, _| bar.reset());
                    }
                    return None;
                };
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll);
                Some((track, hitbox))
            },
            move |bounds, geometry, window, cx| {
                let Some((track, hitbox)) = geometry else {
                    return;
                };
                let alpha = bar.read(cx).opacity(Instant::now());
                if alpha > 0. {
                    let thumb = Bounds::new(
                        point(
                            bounds.left() + px(INSET),
                            bounds.top() + px(track.top + INSET),
                        ),
                        size(
                            px(RAIL_WIDTH - 2. * INSET),
                            px((track.thumb - 2. * INSET).max(1.)),
                        ),
                    );
                    window.paint_quad(
                        fill(
                            thumb,
                            Rgba {
                                a: color.a * alpha,
                                ..color
                            },
                        )
                        .corner_radii(px(2.)),
                    );
                    if alpha < 1. {
                        window.request_animation_frame();
                    }
                }

                let over = bar.clone();
                let over_rail = hitbox.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && event.pressed_button.is_none() {
                        let at = over_rail.is_hovered(window).then_some(event.position);
                        if at != over.read(cx).rail_pointer {
                            over.update(cx, |bar, cx| {
                                bar.rail_pointer = at;
                                if at.is_some() {
                                    bar.activity(cx);
                                }
                            });
                        }
                    }
                });
                let down = bar.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    down.update(cx, |bar, cx| {
                        let Some(track) = bar.track() else { return };
                        let y = f32::from(event.position.y - bounds.top());
                        if (track.top..=track.top + track.thumb).contains(&y) {
                            bar.grab = Some(y - track.top);
                            bar.timer = None;
                        } else {
                            let step = if y < track.top {
                                -track.viewport
                            } else {
                                track.viewport
                            };
                            let offset = track.offset_for_drag(track.top, 0.);
                            bar.scroll_to((offset + step).clamp(0., track.extent));
                        }
                        bar.activity(cx);
                        cx.notify();
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                });

                // Windows captures the mouse through button-up. Track moves
                // in the capture phase, even after leaving the narrow rail.
                let moving = bar.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || moving.read(cx).grab.is_none() {
                        return;
                    }
                    moving.update(cx, |bar, cx| {
                        let grab = bar.grab.unwrap();
                        if event.pressed_button != Some(MouseButton::Left) {
                            bar.grab = None;
                        } else if let Some(track) = bar.track() {
                            let offset = track
                                .offset_for_drag(f32::from(event.position.y - bounds.top()), grab);
                            bar.scroll_to(offset);
                        }
                        bar.activity(cx);
                        cx.notify();
                    });
                    cx.stop_propagation();
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && bar.read(cx).grab.is_some()
                    {
                        bar.update(cx, |bar, cx| {
                            bar.grab = None;
                            bar.activity(cx);
                        });
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .w(px(RAIL_WIDTH))
    }
}
