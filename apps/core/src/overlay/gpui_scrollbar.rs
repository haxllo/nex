//! Scrollbar for the launcher's existing variable-height virtual list. Never
//! measure/render every row to get a thumb: every result band has a fixed DIP
//! height. GPUI's pixel scrollbar helpers only count items measured so far.

use std::time::Instant;

use gpui::{
    AppContext, Bounds, Context, DispatchPhase, Entity, HitboxBehavior, IntoElement, ListOffset,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba,
    ScrollWheelEvent, Styled, Task, canvas, fill, point, px, size,
};

mod geometry;
use super::gpui_grid::{PANEL_FRAME, SCROLLBAR_GUTTER};
use super::gpui_host::motion::{self, Tween};
use geometry::{Activity, Bands, IDLE, INSET, Track};

pub(super) struct ResultsScrollbar {
    list: ListState,
    bands: Bands,
    scroll_tween: Option<Tween>,
    grab: Option<f32>,
    active: Option<Activity>,
    last_scroll: Option<(usize, Pixels)>,
    rail_pointer: Option<Point<Pixels>>,
    timer: Option<Task<()>>,
    animate: bool,
}

impl ResultsScrollbar {
    pub(super) fn new(list: ListState) -> Self {
        Self {
            list,
            bands: Bands::default(),
            scroll_tween: None,
            grab: None,
            active: None,
            last_scroll: None,
            rail_pointer: None,
            timer: None,
            animate: super::platform::animations_enabled(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.scroll_tween = None;
        self.grab = None;
        self.rail_pointer = None;
        self.active = None;
        self.last_scroll = None;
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
        self.scroll_tween = None;
        self.last_scroll = None;
        self.bands = Bands::new(heights, padding);
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.is_some() || self.grab.is_some()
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

    fn release_grab(&mut self) {
        self.grab = None;
        self.active = Some(Activity::shown(Instant::now()));
    }

    fn viewport_height(&self) -> f32 {
        f32::from(self.list.viewport_bounds().size.height)
    }

    fn max_scroll(&self) -> f32 {
        self.bands.max_scroll(self.viewport_height())
    }

    fn list_scroll_px(&self) -> f32 {
        let offset = self.list.logical_scroll_top();
        self.bands
            .pixel_offset(offset.item_ix, f32::from(offset.offset_in_item))
    }

    fn sample_scroll_px(&self, now: Instant) -> f32 {
        self.scroll_tween
            .map_or_else(|| self.list_scroll_px(), |tween| tween.sample(now).0)
    }

    fn set_scroll_px(&self, y: f32) {
        let (item_ix, offset) = self.bands.offset(y.max(0.));
        self.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(offset),
        });
    }

    fn scroll_to(&mut self, y: f32) {
        self.scroll_tween = None;
        self.set_scroll_px(y);
    }

    /// Clears an in-flight wheel/reveal ease when the host jumps the list.
    pub(super) fn cancel_scroll(&mut self) {
        self.scroll_tween = None;
    }

    fn scroll_to_smooth(&mut self, target: f32, now: Instant) {
        let target = target.clamp(0., self.max_scroll());
        let current = self.sample_scroll_px(now);
        if (target - current).abs() < 0.01 {
            return;
        }
        if self.animate {
            self.scroll_tween = Some(Tween::new(current, target, now, motion::GEOMETRY));
        } else {
            self.scroll_tween = None;
            self.set_scroll_px(target);
        }
    }

    /// Adds one wheel delta to the pending target, preserving earlier deltas
    /// that the tween has not reached yet. Returns whether the viewport owns
    /// vertical overflow and the event was consumed.
    pub(super) fn wheel_by(&mut self, distance: f32, now: Instant, cx: &mut Context<Self>) -> bool {
        let viewport = self.viewport_height();
        if self.bands.track(viewport, 0, 0.).is_none() {
            return false;
        }
        let current = self.sample_scroll_px(now);
        let base = self.scroll_tween.map_or(current, |tween| tween.to);
        let target = (base + distance).clamp(0., self.max_scroll());
        if (target - base).abs() < 0.01 {
            return true;
        }
        self.activity(cx);
        if self.animate {
            self.scroll_tween = Some(Tween::new(current, target, now, motion::GEOMETRY));
        } else {
            self.scroll_tween = None;
            self.set_scroll_px(target);
        }
        cx.notify();
        true
    }

    /// Advances the scroll tween before the list lays out this frame.
    pub(super) fn advance_scroll(&mut self, now: Instant) -> bool {
        let Some(tween) = self.scroll_tween else {
            return false;
        };
        let (value, done) = tween.sample(now);
        self.set_scroll_px(value);
        if done {
            self.scroll_tween = None;
            false
        } else {
            true
        }
    }

    /// Reveals a virtual band, easing from the current frame toward the next
    /// intended offset so repeated key presses stay continuous.
    pub(super) fn reveal_band(&mut self, band: usize, now: Instant, cx: &mut Context<Self>) {
        let viewport = self.viewport_height();
        let current = self.sample_scroll_px(now);
        let intended = self.scroll_tween.map_or(current, |tween| tween.to);
        let Some(target) = self.bands.reveal_target(band, viewport, intended) else {
            return;
        };
        let target = target.clamp(0., self.bands.max_scroll(viewport));
        if (target - intended).abs() < 0.01 {
            return;
        }
        self.activity(cx);
        if self.animate {
            self.scroll_tween = Some(Tween::new(current, target, now, motion::CONTENT));
        } else {
            self.scroll_tween = None;
            self.set_scroll_px(target);
        }
        cx.notify();
    }

    /// Grid keeps a stable gutter; list only needs it when overflowing. On
    /// first layout reserve it until the virtual list has reported its bounds.
    pub(super) fn reserve_gutter(&self, grid: bool) -> bool {
        grid || self.list.viewport_bounds().size.height <= px(0.) || self.track().is_some()
    }

    /// At most one pending idle task. During sustained scrolling move only
    /// the deadline; don't spawn a timer or request a redraw per mouse pixel.
    fn activity(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let repaint = self
            .active
            .is_none_or(|old| now.duration_since(old.last) >= IDLE);
        self.active = Some(Activity::renew(self.active, now, self.animate));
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
                    let remaining = bar
                        .active
                        .map(|active| IDLE.saturating_sub(active.last.elapsed()));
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

    /// Captures wheel events over the list before GPUI's list bubble handler
    /// applies an instant jump. Invisible and hitbox-free so clicks pass through.
    pub(super) fn wheel_capture(bar: Entity<Self>) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !bounds.contains(&event.position) {
                        return;
                    }
                    let delta = event.delta.pixel_delta(px(20.0));
                    let distance = -f32::from(delta.y);
                    if distance == 0.0 {
                        return;
                    }
                    if bar.update(cx, |bar, cx| bar.wheel_by(distance, Instant::now(), cx)) {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full()
    }

    pub(super) fn element(
        bar: Entity<Self>,
        color: Rgba,
        grid: bool,
        reserved: bool,
    ) -> impl IntoElement {
        let measure = bar.clone();
        canvas(
            move |bounds, window, cx| {
                let model = measure.read(cx);
                let track = model.track();
                if bounds.size.height > px(0.) && reserved != (grid || track.is_some()) {
                    // A resize can flip overflow after the rows were laid out.
                    // Never paint/hit-test a rail over rows sized without it.
                    measure.update(cx, |bar, cx| {
                        bar.reset();
                        cx.notify();
                    });
                    return None;
                }
                let Some(track) = track else {
                    // Resizing can eliminate overflow before the drag's mouse-up.
                    // Its capture handlers are about to disappear with the rail.
                    if model.is_active() || model.last_scroll.is_some() {
                        measure.update(cx, |bar, _| bar.reset());
                    }
                    return None;
                };
                // Compare the post-layout position, not the input. An outward
                // wheel at an endpoint is not a WebView scroll event.
                let offset = model.list.logical_scroll_top();
                let scroll = (offset.item_ix, offset.offset_in_item);
                if model.last_scroll != Some(scroll) {
                    measure.update(cx, |bar, cx| {
                        if bar.last_scroll.replace(scroll).is_some() {
                            bar.activity(cx);
                        }
                    });
                }
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll);
                Some((track, hitbox))
            },
            move |bounds, geometry, window, cx| {
                let Some((track, hitbox)) = geometry else {
                    return;
                };
                let model = bar.read(cx);
                let (alpha, animating) = if model.grab.is_some() {
                    (1., false)
                } else {
                    model.active.map_or((0., false), |active| {
                        active.sample(Instant::now(), model.animate)
                    })
                };
                if alpha > 0. {
                    let thumb = Bounds::new(
                        point(
                            bounds.left() + px(INSET),
                            bounds.top() + px(track.top + INSET),
                        ),
                        size(
                            px(SCROLLBAR_GUTTER - 2. * INSET),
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
                        .corner_radii(px((SCROLLBAR_GUTTER - 2. * INSET) / 2.)),
                    );
                }
                if animating {
                    window.request_animation_frame();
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
                            bar.scroll_tween = None;
                            bar.grab = Some(y - track.top);
                            bar.timer = None;
                        } else {
                            let step = if y < track.top {
                                -track.viewport
                            } else {
                                track.viewport
                            };
                            let offset = track.offset_for_drag(track.top, 0.);
                            bar.scroll_to_smooth(
                                (offset + step).clamp(0., track.extent),
                                Instant::now(),
                            );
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
                            bar.release_grab();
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
                            bar.release_grab();
                            bar.activity(cx);
                        });
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        // The WebView outline is painted over the panel, while GPUI lays out
        // its children inside a one-DIP border. Align the rail's outer edge.
        .right(px(-PANEL_FRAME))
        .top_0()
        .bottom_0()
        .w(px(SCROLLBAR_GUTTER))
    }
}
