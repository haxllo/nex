//! Settings owns an independent, opt-in optical client. The Launcher keeps its
//! own bridge and flags. Here a normal title bar and its controls remain owned
//! by GPUI/DWM; the optical visual starts at the measured client origin.
use super::{BLUR_PAD, Crop, Gpu, HWND, Presenter, Ticket, draw_panel, glass_ps, now_qpc, source};
use crossbeam_channel::{Receiver, Sender, after, bounded, never, tick};
use std::{
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows_sys::core::BOOL;
use windows_sys::Win32::{
    Foundation::{HWND as RawHwnd, LPARAM, POINT, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute, DwmIsCompositionEnabled},
        Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow},
    },
    System::Threading::GetCurrentProcessId,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            EnumWindows, GUI_INMOVESIZE, GUITHREADINFO, GWL_EXSTYLE, GetClientRect,
            GetForegroundWindow, GetWindowRect,
            GetGUIThreadInfo, GetWindowDisplayAffinity,
            GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
            SPI_GETHIGHCONTRAST, SetWindowDisplayAffinity, SystemParametersInfoW,
            WDA_EXCLUDEFROMCAPTURE, WS_EX_NOREDIRECTIONBITMAP,
        },
    },
};

pub(in crate::overlay) fn configured() -> bool {
    std::env::var("NEX_GPUI_SETTINGS_GLASS").as_deref() == Ok("allow-monitor-capture")
        && crate::overlay::refraction::enabled()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::overlay) struct Placement {
    hwnd: isize,
    monitor: isize,
    screen: (i32, i32, i32, i32),
    crop: Crop,
    dpi: u32,
    dark: bool,
}

impl Placement {
    pub(in crate::overlay) fn measure(
        hwnd: isize, logical: (f32, f32), scale: f32, dark: bool,
    ) -> Option<Self> {
        let value = Self::physical(hwnd, dark)?;
        let (width, height) = value.crop.panel;
        // GPUI logical viewport may round back by one physical pixel. The
        // lower tree always uses the actual Win32 client dimensions.
        if !viewport_matches((width, height), logical, scale, value.dpi) {
            return None;
        }
        Some(value)
    }

    fn physical(raw: isize, dark: bool) -> Option<Self> {
        let hwnd = raw as windows_sys::Win32::Foundation::HWND;
        let mut pid = 0;
        if hwnd.is_null() { return None; }
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if thread == 0 || unsafe {
            pid != GetCurrentProcessId() || GetGUIThreadInfo(thread, &mut gui) == 0
                || gui.flags & GUI_INMOVESIZE != 0
                || GetForegroundWindow() != hwnd || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0
                || IsZoomed(hwnd) != 0
                || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP == 0
        } {
            return None;
        }
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let mut origin = POINT::default();
        let mut rect = RECT::default();
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if dpi == 0 || monitor.is_null() || unsafe {
            GetClientRect(hwnd, &mut rect) == 0 || ClientToScreen(hwnd, &mut origin) == 0
                || GetMonitorInfoW(monitor, &mut info) == 0
        } {
            return None;
        }
        let display = info.rcMonitor;
        let screen = (display.left, display.top, display.right, display.bottom);
        let crop = Crop::measure(
            screen, (origin.x, origin.y, rect.right, rect.bottom), BLUR_PAD,
        )?;
        Some(Self { hwnd: raw, monitor: monitor as isize, screen, crop, dpi, dark })
    }

    fn current(self) -> bool {
        Self::physical(self.hwnd, self.dark) == Some(self)
            && affinity(self.hwnd) == Some(WDA_EXCLUDEFROMCAPTURE)
    }

    fn other_nex_windows_clear(self) -> bool {
        let (w, h) = self.crop.size();
        let left = self.screen.0 + self.crop.left as i32;
        let top = self.screen.1 + self.crop.top as i32;
        let mut sample = Overlap {
            pid: unsafe { GetCurrentProcessId() },
            except: self.hwnd,
            bounds: RECT { left, top, right: left + w as i32, bottom: top + h as i32 },
        };
        // The affinity lease applies to Settings alone. Never feed nearby
        // Launcher, Dock, AppBar or preview pixels into the sampling region.
        unsafe { EnumWindows(Some(check_overlap), (&raw mut sample) as LPARAM) != 0 }
    }
}

struct Overlap {
    pid: u32,
    except: isize,
    bounds: RECT,
}

unsafe extern "system" fn check_overlap(hwnd: RawHwnd, data: LPARAM) -> BOOL {
    // EnumWindows uses this pointer synchronously and does not retain it.
    let sample = unsafe { &*(data as *const Overlap) };
    if hwnd as isize == sample.except || unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } {
        return 1;
    }
    let mut pid = 0;
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 || pid != sample.pid { return 1; }
    let mut cloaked = 0u32;
    if unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as _, (&raw mut cloaked).cast(), 4) >= 0
    } && cloaked != 0 {
        return 1;
    }
    let mut bounds = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut bounds) } == 0 { return 0; }
    let r = &sample.bounds;
    i32::from(!(bounds.left < r.right && bounds.right > r.left
        && bounds.top < r.bottom && bounds.bottom > r.top))
}

fn viewport_matches(pixels: (u32, u32), logical: (f32, f32), scale: f32, dpi: u32) -> bool {
    let physical = |dips: f32| (dips * scale).round();
    scale.is_finite() && (scale - dpi as f32 / 96.).abs() <= 0.01
        && logical.0.is_finite() && logical.1.is_finite()
        && (physical(logical.0) - pixels.0 as f32).abs() <= 1.
        && (physical(logical.1) - pixels.1 as f32).abs() <= 1.
}

fn allowed() -> bool {
    use crate::overlay::platform::transparency_enabled;
    let mut enabled = 0;
    let mut hc = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let eligible = unsafe {
        DwmIsCompositionEnabled(&mut enabled) >= 0 && enabled != 0
            && SystemParametersInfoW(
                SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0,
            ) != 0
    };
    eligible && hc.dwFlags & HCF_HIGHCONTRASTON == 0 && transparency_enabled()
}

fn affinity(hwnd: isize) -> Option<u32> {
    let mut value = 0;
    (unsafe { GetWindowDisplayAffinity(hwnd as _, &mut value) } != 0).then_some(value)
}

fn exclude_own_window(p: Placement) -> Option<u32> {
    let prior = affinity(p.hwnd)?;
    if prior == WDA_EXCLUDEFROMCAPTURE {
        return Some(prior);
    }
    if unsafe { SetWindowDisplayAffinity(p.hwnd as _, WDA_EXCLUDEFROMCAPTURE) } == 0 {
        return None;
    }
    if affinity(p.hwnd) == Some(WDA_EXCLUDEFROMCAPTURE) {
        Some(prior)
    } else {
        unsafe { SetWindowDisplayAffinity(p.hwnd as _, prior) };
        None
    }
}

struct Session {
    hwnd: isize,
    previous_affinity: u32,
    ticket: Ticket,
    capture_stopped: Arc<AtomicBool>,
    stop: Sender<()>,
    release: Sender<()>,
    release_sent: bool,
    worker: JoinHandle<()>,
}

impl Session {
    fn start(p: Placement) -> Option<Self> {
        if !allowed() || Placement::physical(p.hwnd, p.dark) != Some(p) { return None; }
        let previous_affinity = exclude_own_window(p)?;
        let Some(qpc) = now_qpc() else {
            unsafe { SetWindowDisplayAffinity(p.hwnd as _, previous_affinity) };
            return None;
        };
        let ticket = Ticket::new(qpc);
        let worker_ticket = ticket.clone();
        let capture_stopped = Arc::new(AtomicBool::new(false));
        let stopped = capture_stopped.clone();
        let (stop, cancel) = bounded(1);
        let (release, covered) = bounded(1);
        let worker = std::thread::Builder::new().name("gpui-settings-glass".into())
            .spawn(move || worker(p, worker_ticket, stopped, cancel, covered));
        let Ok(worker) = worker else {
            unsafe { SetWindowDisplayAffinity(p.hwnd as _, previous_affinity) };
            return None;
        };
        Some(Self {
            hwnd: p.hwnd, previous_affinity, ticket, capture_stopped, stop, release,
            release_sent: false, worker,
        })
    }

    fn stop_capture(&self) {
        self.ticket.retire();
        let _ = self.stop.try_send(());
    }

    fn restore_affinity(&self, hwnd: isize) {
        if self.hwnd == hwnd && affinity(hwnd) == Some(WDA_EXCLUDEFROMCAPTURE) {
            unsafe { SetWindowDisplayAffinity(hwnd as _, self.previous_affinity) };
        }
    }
}

#[derive(Default)]
pub(in crate::overlay) struct Glass {
    target: Option<Placement>,
    stable_since: Option<Instant>,
    attempted: bool,
    session: Option<Session>,
}

impl Glass {
    pub(in crate::overlay) fn invalidate(&mut self) {
        self.observe(None);
    }

    /// Stop capture as soon as the measured owner or geometry changes. Retain
    /// a previously accepted picture only until GPUI covers it with solid ink.
    pub(in crate::overlay) fn observe(&mut self, target: Option<Placement>) {
        if self.target == target { return; }
        self.target = target;
        self.stable_since = target.map(|_| Instant::now());
        self.attempted = false;
        if let Some(s) = &self.session { s.stop_capture(); }
    }

    pub(in crate::overlay) fn live(&self) -> bool {
        self.target.is_some() && self.session.as_ref().is_some_and(|s| s.ticket.live() && !s.worker.is_finished())
    }

    pub(in crate::overlay) fn failed(&self) -> bool {
        self.target.is_some() && self.attempted
            && self.session.as_ref().is_none_or(|s| !s.ticket.current() || s.worker.is_finished())
    }

    pub(in crate::overlay) fn owns_layer(&self) -> bool {
        self.session.is_some()
    }

    pub(in crate::overlay) fn capture_stopped(&self) -> bool {
        self.session.as_ref().is_none_or(|s| s.capture_stopped.load(Ordering::Acquire) || s.worker.is_finished())
    }

    pub(in crate::overlay) fn needs_covered_turn(&self) -> bool {
        match &self.session {
            Some(s) => s.worker.is_finished() || (!s.release_sent && !s.ticket.current()),
            None => !self.attempted && self.stable_since
                .is_some_and(|since| since.elapsed() >= Duration::from_millis(120)),
        }
    }

    /// Never install, tear down, or replace a backdrop from a transparent
    /// frame. The caller invokes this only after painting its opaque cover,
    /// with a fresh placement read and the Acrylic transition already applied.
    pub(in crate::overlay) fn covered(&mut self, hwnd: isize, current: Option<Placement>) {
        if let Some(s) = &mut self.session
            && (!s.ticket.current() || s.worker.is_finished())
        {
            let _ = s.release.try_send(());
            s.release_sent = true;
            if s.worker.is_finished() {
                s.restore_affinity(hwnd);
                self.session = None;
            }
            return;
        }
        if self.session.is_some() || !self.needs_covered_turn() || self.target != current {
            return;
        }
        let Some(p) = current else { return };
        self.attempted = true;
        self.session = Session::start(p);
        if self.session.is_none() {
            crate::logging::info(
                "[gpui] Settings: Glass unavailable (composition, transparency or affinity); using solid",
            );
        }
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        if let Some(s) = &self.session { s.stop_capture(); }
        // Both senders drop with the view. The worker cannot outlive its
        // channel, and the window owns/discards its affinity when destroyed.
    }
}

fn worker(
    p: Placement, ticket: Ticket, stopped: Arc<AtomicBool>,
    stop: Receiver<()>, cover: Receiver<()>,
) {
    let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
    let mut layer = None;
    if initialized {
        if let Err(e) = optics(p, &ticket, &stop, &mut layer) {
            crate::logging::warn(&format!("[gpui] Settings: Glass unavailable; using solid: {e}"));
        }
    } else {
        crate::logging::warn("[gpui] Settings: Glass unavailable (WinRT); using solid");
    }
    // The Capture pool/session have now closed, but keep the same lower
    // target until the editor has replaced any translucent foreground.
    stopped.store(true, Ordering::Release);
    ticket.retire();
    if layer.is_some() { let _ = cover.recv(); }
    drop(layer);
    if initialized { unsafe { RoUninitialize() }; }
}

fn optics(
    p: Placement, ticket: &Ticket, stop: &Receiver<()>, layer: &mut Option<Presenter>,
) -> Result<(), String> {
    if !ticket.current() || !p.current() || !allowed() { return Ok(()); }
    let hwnd = HWND(p.hwnd as _);
    let gpu = Gpu::acquire(hwnd)?;
    let shader = glass_ps::GlassPs::new(&gpu.device, &gpu.context)?;
    let (w, h) = p.crop.panel;
    let presenter = layer.insert(Presenter::bind(&gpu.device, hwnd, w, h, false)?);
    if !ticket.current() || !p.current() || !allowed() { return Ok(()); }
    let source = source::Capture::new(&gpu, p.monitor, p.crop.display, || {
        ticket.current() && p.current() && allowed() && p.other_nex_windows_clear()
    })
        .map_err(|e| format!("start: {e}"))?;
    let mut deadline = after(Duration::from_secs(2));
    let watch = tick(Duration::from_millis(125));
    let mut last_draw: Option<Instant> = None;
    let look = settings_look(p.dark);
    loop {
        crossbeam_channel::select_biased! {
            recv(stop) -> _ => return Ok(()),
            recv(watch) -> _ => {
                if !ticket.current() || !p.current() || !allowed() { return Ok(()); }
            }
            recv(deadline) -> _ => return Err("no fresh frame".into()),
            recv(source.closed) -> _ => return Err("display closed".into()),
            recv(source.frames) -> event => {
                event.map_err(|_| "frame notification closed")?;
                if !ticket.current() || !p.current() { return Ok(()); }
                let Some(frame) = source.acquire().map_err(|e| format!("frame: {e}"))? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| format!("timestamp: {e}"))?;
                if !ticket.accepts(stamp.Duration) || last_draw.is_some_and(|at| at.elapsed() < Duration::from_millis(32)) {
                    frame.Close().map_err(|e| format!("release: {e}"))?;
                    continue;
                }
                if !p.other_nex_windows_clear() {
                    frame.Close().map_err(|e| format!("release: {e}"))?;
                    return Err("another Nex window overlaps the Glass crop".into());
                }
                let texture = source.texture(&frame).map_err(|e| format!("surface: {e}"))?;
                // The standard Windows frame owns the outer corners. The
                // rectangular shader face is clipped with the DComp HWND.
                draw_panel(&gpu, presenter, &shader, p.crop, p.dpi, 0., &look, &texture)?;
                drop(texture);
                frame.Close().map_err(|e| format!("release: {e}"))?;
                if !ticket.current() || !p.current() { return Ok(()); }
                presenter.present()?;
                last_draw = Some(Instant::now());
                if !ticket.live() {
                    unsafe { presenter.dcomp.WaitForCommitCompletion() }
                        .map_err(|e| format!("commit: {e}"))?;
                    if !p.current() || !ticket.acknowledge() { return Ok(()); }
                    deadline = never();
                    crate::logging::info(&format!(
                        "[gpui] Settings: Glass presented {w}x{h}px dpi={} lower-tree cursor=off",
                        p.dpi,
                    ));
                }
            }
        }
    }
}

fn settings_look(dark: bool) -> glass_ps::Look {
    // Preserve the historic live lens, but give a reading surface a quieter,
    // narrower rim, less color split, no painted shadow and an anchored tint.
    let tint = if dark { [0.065, 0.078, 0.1, 0.54] } else { [0.96, 0.97, 0.98, 0.52] };
    glass_ps::Look {
        depth: 1.65,
        max_bezel: 26.,
        dispersion: 0.016,
        blur: 2.6,
        saturate: 1.15,
        rim: 0.2,
        shadow: [0.; 3],
        ..glass_ps::Look::clear(tint)
    }
}

#[cfg(test)]
mod gpui_settings_glass_tests {
    use super::*;

    #[test]
    fn settings_viewport_must_match_the_current_physical_client_and_dpi() {
        for (dpi, scale) in [(96, 1.), (120, 1.25), (144, 1.5)] {
            let natural = ((736. * scale) as u32, (560. * scale) as u32);
            assert!(viewport_matches(natural, (736., 560.), scale, dpi));
            assert!(!viewport_matches(natural, (734., 560.), scale, dpi));
            assert!(!viewport_matches(natural, (736., 560.), scale, dpi + 24));
        }
        assert!(!viewport_matches((736, 560), (736., f32::NAN), 1., 96));
    }

    #[test]
    fn settings_lens_is_refractive_but_quieter_than_the_launcher() {
        for dark in [false, true] {
            let settings = settings_look(dark);
            let legacy = glass_ps::Look::clear(settings.tint);
            assert!(settings.depth > 0. && settings.zoom > 1.);
            assert!(settings.depth < legacy.depth && settings.max_bezel < legacy.max_bezel);
            assert!(settings.dispersion > 0. && settings.dispersion < legacy.dispersion);
            assert_eq!(settings.shadow[0], 0.);
        }
    }

    #[test]
    fn rapid_relayout_does_not_arm_glass_before_the_new_solid_frame() {
        let and = |w| Placement {
            hwnd: 1, monitor: 2, dpi: 96, dark: false, screen: (-1920, -220, 0, 860),
            crop: Crop::measure((-1920, -220, 0, 860), (-1800, -100, w, 500), BLUR_PAD).unwrap(),
        };
        let mut glass = Glass::default();
        glass.observe(Some(and(730)));
        assert!(!glass.live() && !glass.needs_covered_turn());
        glass.stable_since = Some(Instant::now() - Duration::from_secs(1));
        assert!(glass.needs_covered_turn());
        glass.observe(Some(and(726)));
        glass.observe(Some(and(730)));
        assert!(!glass.live() && !glass.needs_covered_turn());
        glass.invalidate();
        assert!(glass.capture_stopped() && !glass.needs_covered_turn());
    }
}
