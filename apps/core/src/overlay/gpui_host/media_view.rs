//! Native Now Playing. The existing SMTC worker supplies immutable snapshots;
//! the UI never enumerates sessions, reads artwork, or executes a transport.
use super::*;
use crate::media::{MediaState, TrackIdentity, Transport};
use base64::Engine as _;
use gpui::{ClickEvent, MouseButton, MouseDownEvent, MouseUpEvent};
use std::sync::RwLock;

mod geometry;
mod render;
use geometry::{PlaybackClock, accepts_switch, active_source, seek_at, time_label};

struct Snapshot {
    started: u64,
    track: Arc<TrackIdentity>,
    state: MediaState,
    cover: Option<Arc<gpui::Image>>,
}
static FEED: RwLock<Option<Arc<Snapshot>>> = RwLock::new(None);

/// Called only after the background snapshot completes within its timeout.
pub(in crate::overlay) fn publish_media(state: MediaState, started: u64) {
    let cover = state.art.as_deref().and_then(|uri| {
        let previous = FEED.read().ok()?.clone();
        if let Some(previous) = previous
            && previous.state.art.as_deref() == Some(uri)
        {
            return previous.cover.clone();
        }
        let (kind, data) = uri.strip_prefix("data:")?.split_once(";base64,")?;
        let format = gpui::ImageFormat::from_mime_type(kind)?;
        // Only raster thumbnails belong to this path; use initials otherwise.
        if format == gpui::ImageFormat::Svg {
            return None;
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?;
        Some(Arc::new(gpui::Image::from_bytes(format, bytes)))
    });
    if let Ok(mut slot) = FEED.write() {
        *slot = Some(Arc::new(Snapshot {
            started,
            track: Arc::new(TrackIdentity::new(
                &state.title,
                &state.artist,
                &state.album,
            )),
            state,
            cover,
        }));
    }
}

use crate::media::unix_millis as now_ms;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Rail {
    Progress,
    Volume,
}
#[derive(Clone)]
struct Drag {
    rail: Rail,
    key: String,
    track: Arc<TrackIdentity>,
    fraction: f64,
}

#[derive(Default)]
pub(super) struct MediaPage {
    pub(super) open: bool,
    source: Option<Arc<Snapshot>>,
    query: String,
    show_id: u64,
    pending: Option<(String, u64)>,
    clock: PlaybackClock,
    drag: Option<Drag>,
    motion: bool,
    paint_at: u64,
    phase_ms: u64,
    refresh_at: u64,
}

impl MediaPage {
    pub(super) fn close(&mut self) {
        self.open = false;
        self.pending = None;
        self.drag = None;
        self.clock = Default::default();
        self.phase_ms = 0;
    }
}

impl PanelSpike {
    pub(super) fn media_height_dip(&self) -> Option<f64> {
        self.media.open.then_some(owned_geometry::MEDIA)
    }

    pub(super) fn sync_media(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.media.open && (!visible || self.query.as_ref() != self.media.query) {
            self.media.close();
            cx.notify();
        }
        if !visible {
            return;
        }
        // The mirror already wakes while visible. Reuse it, never a perpetual
        // animation task. Search/hidden/paused surfaces do no animation work.
        if self.media.open {
            let now = now_ms();
            if now.saturating_sub(self.media.refresh_at) >= 1000 {
                self.media.refresh_at = now;
                let _ = self.events.send(OverlayEvent::MediaRefresh);
            }
            if let Some(source) = &self.media.source {
                let playing = source.state.status == "playing"
                    && active_source(
                        source.state.active,
                        &source.state.session_key,
                        source.state.sampled_ms,
                        now,
                    );
                let elapsed = now.saturating_sub(self.media.paint_at);
                if playing && elapsed >= if self.media.motion { 33 } else { 250 } {
                    if self.media.motion {
                        self.media.phase_ms = (self.media.phase_ms + elapsed.min(100)) % 3600;
                    }
                    self.media.paint_at = now;
                    cx.notify();
                } else if !playing {
                    self.media.paint_at = now;
                }
            }
        }
        let Some(next) = FEED.try_read().ok().and_then(|s| s.clone()) else {
            return;
        };
        if self
            .media
            .source
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &next))
        {
            return;
        }
        let m = &next.state;
        if let Some((key, since)) = &self.media.pending {
            if !accepts_switch(
                key,
                *since,
                next.started,
                &m.session_key,
                m.sessions.iter().any(|s| &s.key == key),
                now_ms(),
            ) {
                return;
            }
            self.media.pending = None;
        }
        if self
            .media
            .drag
            .as_ref()
            .is_some_and(|d| d.key != m.session_key || d.track != next.track)
        {
            self.media.drag = None;
        }
        if let Some(old) = self.media.source.replace(next.clone())
            && let Some(old_art) = &old.cover
            && !next
                .cover
                .as_ref()
                .is_some_and(|art| Arc::ptr_eq(art, old_art))
        {
            old_art.clone().remove_asset(cx);
        }
        if self.media.open {
            if m.active {
                self.media.clock.sync(
                    &m.session_key,
                    &m.title,
                    &m.artist,
                    m.status == "playing",
                    m.position_secs,
                    m.duration_secs,
                    m.sampled_ms,
                    now_ms(),
                );
            } else {
                self.media.close();
            }
            cx.notify();
        }
    }

    pub(super) fn open_media(&mut self, cx: &mut Context<Self>) -> bool {
        if self.media.open || !interactive_mode() {
            return false;
        }
        let Some(snap) = &self.media.source else {
            return false;
        };
        if !FEED.try_read().is_ok_and(|slot| {
            slot.as_ref()
                .is_some_and(|latest| Arc::ptr_eq(latest, snap))
        }) {
            return false;
        }
        let m = &snap.state;
        if !active_source(m.active, &m.session_key, m.sampled_ms, now_ms()) {
            return false;
        }
        let Some(id) = self
            .state
            .lock()
            .ok()
            .and_then(|s| (s.visible && !s.bento_view).then_some(s.show_id))
        else {
            return false;
        };
        // A stationary pointer from the results surface must not run a deferred
        // hover selection behind the player or reselect a row on Tab back.
        self.pointer_active = false;
        self.probe_on_render = false;
        self.pointer_probe = None;
        self.result_menu = None;
        self.media.open = true;
        self.media.show_id = id;
        self.media.motion = crate::overlay::platform::animations_enabled();
        self.media.paint_at = now_ms();
        self.media.refresh_at = self.media.paint_at;
        self.media.query = self.search.read(cx).content().as_ref().to_owned();
        self.media.clock.sync(
            &m.session_key,
            &m.title,
            &m.artist,
            m.status == "playing",
            m.position_secs,
            m.duration_secs,
            m.sampled_ms,
            now_ms(),
        );
        let _ = self.events.send(OverlayEvent::MediaRefresh);
        cx.notify();
        true
    }

    fn media_current(&self, key: &str) -> bool {
        self.media.open
            && self.media.pending.is_none()
            && self
                .state
                .lock()
                .is_ok_and(|s| s.visible && !s.bento_view && s.show_id == self.media.show_id)
            && FEED.try_read().is_ok_and(|s| {
                s.as_ref().is_some_and(|s| {
                    active_source(
                        s.state.active,
                        &s.state.session_key,
                        s.state.sampled_ms,
                        now_ms(),
                    ) && s.state.session_key == key
                })
            })
    }

    fn transport(&self, key: &str, intent: Transport) {
        if self.media_current(key) {
            let _ = self
                .events
                .send(OverlayEvent::MediaTransportFor(key.to_owned(), intent));
        }
    }

    fn select_media(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.media.open
            || !self
                .state
                .lock()
                .is_ok_and(|s| s.visible && !s.bento_view && s.show_id == self.media.show_id)
        {
            return;
        }
        let valid = FEED.try_read().is_ok_and(|s| {
            s.as_ref().is_some_and(|s| {
                active_source(
                    s.state.active,
                    &s.state.session_key,
                    s.state.sampled_ms,
                    now_ms(),
                ) && s.state.sessions.len() > 1
                    && s.state.sessions.iter().any(|x| x.key == key)
            })
        });
        if !valid {
            return;
        }
        self.media.pending = Some((key.to_owned(), now_ms()));
        self.media.drag = None;
        let _ = self.events.send(OverlayEvent::MediaSession(key.to_owned()));
        cx.notify();
    }

    fn media_keys(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if self.search.read(cx).is_composing() || k.modifiers.modified() {
            return;
        }
        let Some(snap) = self.media.source.clone() else {
            return;
        };
        let m = &snap.state;
        match k.key.as_str() {
            "escape" | "tab" => {
                if !event.is_held {
                    self.consumed_surface_key =
                        Some(if k.key == "escape" { "escape" } else { "tab" });
                    self.media.close();
                    cx.notify();
                }
            }
            "space" => self.transport(&m.session_key, Transport::Toggle),
            "left" => self.transport(&m.session_key, Transport::Previous),
            "right" => self.transport(&m.session_key, Transport::Next),
            "up" | "down" if m.volume_supported => {
                self.transport(
                    &m.session_key,
                    Transport::VolumeStep(if k.key == "up" { 5 } else { -5 }),
                );
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
