//! The Win32 shell owner is a message target, never a painter. Its region
//! is empty even while the independent GPUI tool window is visible.
use crate::overlay::bar::{
    self as bar, BAR_AVAILABLE, BAR_HEARTBEAT_MS, BAR_SHOWN, DISPLAY_DIRTY, FULLSCREEN_POLL_MS,
    STATUS_POLL, VISIBLE_POLL_MS, refresh, region, reservation,
};
use super::{
    BarConfig, BarWindow,
    lifetime::{Desktop, Frame, HEARTBEAT, Lifetime, Phase},
    runtime, window,
};
use crate::overlay::model::OverlayEvent;
use std::{
    sync::{
        atomic::Ordering,
        mpsc::{Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SW_SHOWNOACTIVATE, ShowWindow};

struct Owner {
    config: BarConfig,
    settings_revision: usize,
    actions: crossbeam_channel::Sender<OverlayEvent>,
    window: Option<BarWindow>,
    privacy_at: Option<Instant>,
}

fn unavailable() {
    BAR_AVAILABLE.store(false, Ordering::Release);
    BAR_SHOWN.store(false, Ordering::Release);
    BAR_HEARTBEAT_MS.store(0, Ordering::Release);
}

impl Desktop for Owner {
    fn advance(&mut self) -> Result<Frame, &'static str> {
        // The bar thread can start first. Wait without creating a window
        // or claiming an edge; the lifecycle bounds a missing initial bridge.
        let start = match runtime::bridge() {
            Err(_) if self.window.is_none() => return Ok(Frame::Waiting),
            result => result?,
        };
        // BarConfig carries the startup/settings-save theme. Windows can
        // switch light/dark independently, including while the bar is parked.
        let revision = super::acrylic::revision();
        if self.window.is_none() || self.settings_revision != revision {
            self.config.theme = crate::overlay::platform::detect_system_theme();
            self.settings_revision = revision;
        }
        let dirty = DISPLAY_DIRTY.swap(false, Ordering::AcqRel);
        let shell_dirty = reservation::take_callback();
        if self.window.is_none() {
            let mut w = BarWindow::create_owner(self.actions.clone())
                .map_err(|_| "could not create shell owner")?;
            // Only position this hidden window. No ABM_NEW or ABM_SETPOS yet.
            w.edge
                .place(0)
                .map_err(|_| "could not measure shell edge")?;
            let band = window::exact_host(w.hwnd.0 as _).ok_or("unsupported strip dimensions")?;
            let empty = region::geometry(band.w, band.h, band.h, true, None)
                .ok_or("invalid shell region")?;
            if !region::install(w.hwnd, empty) {
                return Err("owner could not relinquish hit testing");
            }
            self.window = Some(w);
        }
        let w = self.window.as_mut().ok_or("shell owner missing")?;
        if dirty {
            w.edge.place(0).map_err(|_| "display geometry changed")?;
        } else if shell_dirty {
            w.edge.reflow(0).map_err(|_| "could not reflow AppBar")?;
        }
        let band = window::exact_host(w.hwnd.0 as _).ok_or("invalid shell band")?;
        if let Some(s) = w.strip.session.as_ref() {
            if s.band != band {
                return Ok(Frame::Moved);
            }
            if w.native_live
                && (s.control.is_closed()
                    || s.last_ui.elapsed() >= HEARTBEAT
                    || !window::owned(s.hwnd, s.token)
                    || !window::placed(s.hwnd, band)
                    || !window::revealed(s.hwnd)
                    || !unsafe { IsWindowVisible(w.hwnd) }.as_bool())
            {
                return Err("lost live AppBar renderer");
            }
        }
        // Reuse the same typed host samples and device workers as the other
        // native windows. No serialization, page commands or glass worker.
        if crate::status::take_audio_update() {
            crate::status::refresh_audio_cache(&mut w.machine);
            w.machine_revision = w.machine_revision.wrapping_add(1);
        }
        let brightness = w.brightness.update(w.hwnd.0 as _, w.native_live, dirty);
        let radios = crate::status::take_radio_update();
        let now = Instant::now();
        let privacy_due = self
            .privacy_at
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1));
        if privacy_due {
            self.privacy_at = Some(now);
            let privacy = crate::status::privacy_now();
            if privacy != w.machine.privacy {
                w.machine.privacy = privacy;
                w.machine_revision = w.machine_revision.wrapping_add(1);
            }
        }
        if w.refresh.next(
            now,
            true,
            false,
            brightness || radios,
            STATUS_POLL,
        ) == refresh::Update::SampleAndPresent
        {
            let reading = w.brightness.reading();
            w.machine = crate::status::read_with_brightness(reading.level, reading.token);
            w.machine_revision = w.machine_revision.wrapping_add(1);
        }
        w.advance_strip(&self.config, Instant::now(), band, start)?;
        let s = w.strip.session.as_ref().ok_or("lost session")?;
        if s.hwnd == 0 {
            return Ok(Frame::Waiting);
        }
        if w.native_live {
            Ok(Frame::Live)
        } else {
            Ok(Frame::Painted)
        }
    }

    fn fullscreen(&self) -> bool {
        crate::window_list::foreground_is_fullscreen()
    }

    fn reserve(&mut self) -> Result<bool, &'static str> {
        let w = self.window.as_mut().ok_or("shell owner missing")?;
        let s = w.strip.session.as_ref().ok_or("missing frame")?;
        // A peer AppBar can move this band at the exact moment we register.
        // Retain that new position but return the reservation immediately if
        // it differs; only a matching new frame can start another attempt.
        w.edge.acquire(0).map_err(|_| "shell refused the edge")?;
        Ok(window::exact_host(w.hwnd.0 as _) == Some(s.band))
    }
    fn work_area_excludes_strip(&self) -> Result<bool, &'static str> {
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
        };
        let w = self.window.as_ref().ok_or("shell owner missing")?;
        let band = w.strip.session.as_ref().ok_or("missing frame")?.band;
        let monitor = unsafe { MonitorFromWindow(w.hwnd, MONITOR_DEFAULTTONULL) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if monitor.0.is_null() || !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return Err("cannot verify AppBar work area");
        }
        // Compare physical coordinates on this HWND's monitor. A peer bar
        // may have reserved additional space above or below our strip.
        Ok(super::lifetime::excludes_strip(
            band.y,
            band.h,
            info.rcWork.top,
        ))
    }

    fn reassert(&mut self) -> Result<bool, &'static str> {
        let w = self.window.as_mut().ok_or("shell owner missing")?;
        let s = w.strip.session.as_ref().ok_or("missing frame")?;
        crate::logging::warn(
            "[nex][bar] work area overlaps the native strip; reasserting the top edge",
        );
        // ABM_SETPOS always reports success and a stale work area may
        // still yield the *same* ABM_QUERYPOS result. Bypass the echo
        // cache once on this existing registration, never on every callback.
        w.edge.place(0).map_err(|_| "could not reassert AppBar")?;
        Ok(window::exact_host(w.hwnd.0 as _) == Some(s.band))
    }

    fn reveal(&mut self) -> Result<(), &'static str> {
        let w = self.window.as_mut().ok_or("shell owner missing")?;
        let s = w.strip.session.as_ref().ok_or("missing renderer")?;
        unsafe {
            let _ = ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
        }
        if !unsafe { IsWindowVisible(w.hwnd) }.as_bool()
            || runtime::bridge().is_err()
            || s.control.is_closed()
            || s.last_ui.elapsed() >= HEARTBEAT
            || window::exact_host(w.hwnd.0 as _) != Some(s.band)
            || !window::owned(s.hwnd, s.token)
            || !window::placed(s.hwnd, s.band)
            || !window::cloak(s.hwnd, false)
            || !window::revealed(s.hwnd)
        {
            return Err("could not reveal verified native frame");
        }
        w.native_live = true;
        crate::logging::info(&format!(
            "[nex][bar] page-free GPUI strip presented; one {}px reservation; six native dropdowns",
            s.band.h
        ));
        Ok(())
    }
    fn publish(&self) {
        let Some(s) = self
            .window
            .as_ref()
            .filter(|w| w.native_live)
            .and_then(|w| w.strip.session.as_ref())
        else {
            unavailable();
            return;
        };
        // The owner's polls cannot keep a hung GPUI thread alive. Do not
        // advance the public heartbeat past the last renderer acknowledgement.
        let stamp = bar::now_ms().saturating_sub(s.last_ui.elapsed().as_millis() as u64);
        BAR_HEARTBEAT_MS.store(stamp, Ordering::Release);
        BAR_SHOWN.store(true, Ordering::Release);
        BAR_AVAILABLE.store(true, Ordering::Release);
    }
    fn release(&mut self, keep_geometry: bool) {
        unavailable();
        if keep_geometry {
            if let Some(w) = self.window.as_mut() {
                w.release();
            }
        } else {
            drop(self.window.take());
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.release(false);
        runtime::shutdown();
    }
}

pub(in crate::overlay::bar) fn run(
    config: BarConfig,
    rx: Receiver<BarConfig>,
    actions: crossbeam_channel::Sender<OverlayEvent>,
) {
    unavailable();
    // Establish the monotonic epoch before the first paint timestamp.
    let _ = bar::now_ms();
    crate::logging::info("[nex][bar] page-free GPUI mode selected; no AppBar WebView");
    let mut owner = Owner {
        config,
        settings_revision: super::acrylic::revision(),
        actions,
        window: None,
        privacy_at: None,
    };
    let mut state = Lifetime::default();
    loop {
        bar::pump_messages();
        loop {
            match rx.try_recv() {
                Ok(config) => owner.config = config,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let enabled = owner.config.enabled;
        let before = state.phase;
        let result = state.tick(&mut owner, Instant::now(), enabled);
        match result {
            Err(reason) => crate::logging::warn(&format!(
                "[nex][bar] native AppBar unavailable: {reason}; edge released, will retry"
            )),
            Ok(Phase::Fullscreen) if before != Phase::Fullscreen => {
                crate::logging::info("[nex][bar] fullscreen; native edge released")
            }
            _ => {}
        }
        let wait = match state.phase {
            Phase::Preparing | Phase::Visible => VISIBLE_POLL_MS,
            _ => FULLSCREEN_POLL_MS,
        };
        bar::wait_pumping(Duration::from_millis(wait));
    }
}
