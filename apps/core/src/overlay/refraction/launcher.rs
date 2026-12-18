//! Opt-in native launcher material. GPUI 0.2.2 binds the top DirectComposition
//! tree. The lower tree on the *same* excluded HWND holds the optical surface:
//! no sibling to align, cloak, focus, clip or independently exclude.
//!
//! The UI sends measured geometry and polls one acknowledgement on its existing
//! mirror tick. It never waits for a frame. An old size, even A -> B -> A, and
//! a previous show each own different readiness flags. Opaque until proven.
pub(super) mod gate;
pub(super) mod geometry;
pub(super) mod palette;
pub(super) mod source;
#[cfg(test)]
mod optics_test;

use self::{gate::{CoverToken, InkFrame, Ticket}, geometry::Crop, palette::Watch};
use super::{BLUR_PAD, CORNER_RADIUS, Gpu, HWND, Presenter, glass_ps};
use crate::overlay::gpui_theme::ThemeMode;
use glass_ps::InkTone;

impl InkTone {
    pub(crate) fn mode(self) -> ThemeMode {
        match self {
            Self::White => ThemeMode::Dark,
            Self::Black => ThemeMode::Light,
        }
    }
}
use crate::config::PanelBackground;
use crossbeam_channel::{Receiver, Sender, after, never, tick, unbounded};
use std::{
    cell::{Cell, RefCell},
    sync::{OnceLock, atomic::{AtomicBool, AtomicUsize, Ordering}},
    time::{Duration, Instant},
};
use windows::Win32::{
    Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D, ID3D11RenderTargetView},
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct View {
    hwnd: isize,
    monitor: isize,
    crop: Crop,
    dpi: u32,
    background: PanelBackground,
    optics: LauncherOptics,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LauncherOptics {
    Liquid,
    OpticalBaseline,
    ClassicCorner,
    ClassicUnfolded,
}

impl LauncherOptics {
    fn parse(value: Option<&str>) -> Self {
        match value {
            None | Some("liquid") => Self::Liquid,
            Some("classic-corner") => Self::ClassicCorner,
            Some("classic-unfolded") => Self::ClassicUnfolded,
            _ => Self::OpticalBaseline,
        }
    }

    fn adapts_ink(self) -> bool { matches!(self, Self::ClassicUnfolded | Self::Liquid) }

    fn for_process() -> Self {
        static PROFILE: OnceLock<LauncherOptics> = OnceLock::new();
        *PROFILE.get_or_init(|| {
            Self::parse(std::env::var("NEX_GPUI_LAUNCHER_GLASS_PROFILE").ok().as_deref())
        })
    }
}

#[derive(Clone)]
struct Request {
    view: View,
    ticket: Ticket,
}

// A queued command is already a possible owner of the lower target.
// GPUI cannot bind Acrylic while a command is in flight, during a one-shot
// refresh, or until the worker's Presenter and source have both dropped.
#[derive(Default)]
struct LowerSlot(AtomicUsize);

impl LowerSlot {
    fn reserve(&self) -> Reservation<'_> {
        self.0.fetch_add(1, Ordering::AcqRel);
        Reservation(self)
    }

    fn occupied(&self) -> bool { self.0.load(Ordering::Acquire) != 0 }
}

struct Reservation<'a>(&'a LowerSlot);
impl Drop for Reservation<'_> {
    fn drop(&mut self) { self.0.0.fetch_sub(1, Ordering::AcqRel); }
}

static LOWER_SLOT: LowerSlot = LowerSlot(AtomicUsize::new(0));
struct Work {
    request: Request,
    _slot: Reservation<'static>,
}

struct Bridge {
    sender: Sender<Option<Work>>,
    current: Option<Request>,
}

thread_local! {
    static BRIDGE: RefCell<Option<Bridge>> = const { RefCell::new(None) };
    static LAST: Cell<(Option<InkTone>, bool, bool)> = const { Cell::new((None, false, false)) };
    static START_FAILED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn retiring() -> bool {
    LOWER_SLOT.occupied()
}

static DISPLAY_CONSENT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_display_consent(allowed: bool) {
    DISPLAY_CONSENT.store(allowed, Ordering::Release);
}

fn display_allowed() -> bool {
    DISPLAY_CONSENT.load(Ordering::Acquire) || preview_override()
}

pub(in crate::overlay) fn preview_override() -> bool {
    static PREVIEW: OnceLock<bool> = OnceLock::new();
    *PREVIEW.get_or_init(|| {
        monitor_preview_allowed(std::env::var("NEX_GPUI_LAUNCHER_MATERIALS").ok().as_deref())
    })
}

fn monitor_preview_allowed(value: Option<&str>) -> bool {
    value == Some("allow-monitor-capture")
}

pub(crate) fn requested(background: PanelBackground, excluded: bool) -> bool {
    background == PanelBackground::Glass
        && excluded
        && display_allowed()
        && super::enabled()
        && crate::overlay::platform::transparency_enabled()
}

pub(crate) fn changed() -> bool {
    let now = (ink(), retiring(), failed());
    LAST.replace(now) != now
}

#[cfg(test)]
pub(crate) fn live() -> bool { ink().is_some() }

pub(crate) struct PaletteCover(Ticket, CoverToken);

impl PaletteCover {
    pub(crate) fn painted(self) { self.0.cover_painted(self.1); }
}

/// The foreground theme and the panel fill must consume the same
/// snapshot. Never independently reopen the background while rendering.
pub(crate) struct ForegroundPalette {
    pub(crate) live: Option<InkTone>,
    pub(crate) covered: Option<InkTone>,
    pub(crate) receipt: Option<PaletteCover>,
}

pub(crate) fn foreground() -> ForegroundPalette {
    let mut view = ForegroundPalette { live: None, covered: None, receipt: None };
    BRIDGE.with_borrow(|slot| {
        if let Some(r) = slot.as_ref().and_then(|bridge| bridge.current.as_ref()) {
            match r.ticket.frame() {
                InkFrame::Solid => {}
                InkFrame::Live(ink) => view.live = Some(ink),
                InkFrame::Cover(ink, receipt) => {
                    view.covered = Some(ink);
                    view.receipt = receipt.map(|token| PaletteCover(r.ticket.clone(), token));
                }
            }
        }
    });
    view
}

pub(crate) fn ink() -> Option<InkTone> {
    BRIDGE.with_borrow(|slot| {
        slot.as_ref()
            .and_then(|bridge| bridge.current.as_ref())
            .and_then(|request| request.ticket.ink())
    })
}

pub(crate) fn failed() -> bool {
    START_FAILED.get() || BRIDGE.with_borrow(|slot| {
        slot.as_ref().and_then(|b| b.current.as_ref()).is_some_and(|r| r.ticket.failed())
    })
}

pub(crate) fn stop() {
    START_FAILED.set(false);
    BRIDGE.with_borrow_mut(|slot| {
        if let Some(bridge) = slot
            && let Some(request) = bridge.current.take()
        {
            request.ticket.retire();
            let _ = bridge.sender.send(None);
        }
    });
}

// WGC timestamps use the compositor's QPC clock in 100 ns units. A frame
// queued before this exact placement must never open the foreground gate.
pub(super) fn now_qpc() -> Option<i64> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    let (mut count, mut hz) = (0, 0);
    if unsafe {
        QueryPerformanceFrequency(&mut hz) == 0 || QueryPerformanceCounter(&mut count) == 0
    } || hz <= 0
    {
        return None;
    }
    i64::try_from(i128::from(count) * 10_000_000 / i128::from(hz)).ok()
}

pub(crate) fn present(
    hwnd: isize,
    monitor: isize,
    bounds: windows_sys::Win32::Foundation::RECT,
    client: (i32, i32, i32, i32),
    dpi: u32,
    background: PanelBackground,
) {
    if background != PanelBackground::Glass {
        return stop();
    }
    if failed() {
        // Do not continuously reopen Windows capture if the GPU or source
        // failed. Restart is allowed after hiding or leaving this material.
        return;
    }
    let display = (bounds.left, bounds.top, bounds.right, bounds.bottom);
    // The original 58 px catches the lens neighborhood at 96 DPI; scale
    // the padded neighborhood, not the crop origin or the visible contour.
    let pad = (u64::from(BLUR_PAD) * u64::from(dpi)).div_ceil(96) as u32;
    let Some(crop) = Crop::measure(display, client, pad) else {
        stop();
        START_FAILED.set(true);
        crate::logging::warn("[gpui] launcher lens unavailable: capture crop does not fit the monitor");
        return;
    };
    let Some(after_qpc) = now_qpc() else {
        stop();
        START_FAILED.set(true);
        crate::logging::warn("[gpui] launcher lens unavailable: no compositor clock");
        return;
    };
    let view = View {
        hwnd,
        monitor,
        crop,
        dpi,
        background,
        optics: LauncherOptics::for_process(),
    };
    BRIDGE.with_borrow_mut(|slot| {
        if slot.is_none() {
            let (sender, commands) = unbounded();
            if std::thread::Builder::new()
                .name("gpui-launcher-material".into())
                .spawn(move || worker(commands))
                .is_err()
            {
                START_FAILED.set(true);
                crate::logging::warn("[gpui] launcher lens unavailable: no worker");
                return;
            }
            *slot = Some(Bridge {
                sender,
                current: None,
            });
        }
        let Some(bridge) = slot else { return };
        if bridge.current.as_ref().is_some_and(|r| r.view == view) {
            return;
        }
        let request = Request {
            view,
            ticket: Ticket::new(after_qpc),
        };
        if let Some(old) = bridge.current.replace(request.clone()) {
            old.ticket.retire();
        }
        let work = Work { request, _slot: LOWER_SLOT.reserve() };
        if bridge.sender.send(Some(work)).is_err() {
            *slot = None;
            START_FAILED.set(true);
            crate::logging::warn("[gpui] launcher lens unavailable: worker disconnected");
        }
    });
}

fn worker(commands: Receiver<Option<Work>>) {
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        crate::logging::warn("[gpui] launcher lens unavailable: cannot initialize WinRT");
        // Mark every request that gets through the spawn race without ever
        // accepting GPU work or capture. The foreground stays solid.
        for work in commands.iter().flatten() {
            work.request.ticket.fail();
        }
        return;
    }
    let mut next = None;
    loop {
        let mut latest = match next.take() {
            Some(request) => Some(request),
            None => match commands.recv() {
                Ok(value) => value.map(|r| (r, None)),
                Err(_) => break,
            },
        };
        while let Ok(newer) = commands.try_recv() {
            latest = newer.map(|r| (r, None));
        }
        let Some((mut work, held)) = latest else { continue };
        match session(&commands, &mut work, held) {
            // Keep the reservation while a static backdrop causes the
            // existing one-shot session refresh.
            Ok(SessionStep::Refresh(ink)) => next = Some((work, ink)),
            Ok(SessionStep::Switch(value)) => {
                work.request.ticket.retire();
                next = value.map(|r| (r, None));
            }
            Err(error) => {
                work.request.ticket.fail();
                if work.request.ticket.failed() {
                    crate::logging::warn(&format!(
                        "[gpui] launcher refracting lens stopped: {error}; using native fallback"
                    ));
                }
            }
        }
    }
    unsafe { RoUninitialize() };
}

fn owner_visible(hwnd: isize) -> bool {
    crate::overlay::gpui_host::owner_hwnd() == Some(hwnd)
        && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd as _) != 0 }
}

pub(in crate::overlay) fn capture_excluded(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };
    let mut affinity = 0;
    (unsafe { GetWindowDisplayAffinity(hwnd as _, &mut affinity) != 0 })
        && affinity == WDA_EXCLUDEFROMCAPTURE
}

fn may_capture(hwnd: isize, ticket: &Ticket) -> bool {
    display_allowed() && ticket.current() && owner_visible(hwnd) && capture_excluded(hwnd)
}

enum SessionStep {
    Switch(Option<Work>),
    Refresh(Option<InkTone>),
}

fn session(
    commands: &Receiver<Option<Work>>,
    work: &mut Work,
    held_ink: Option<InkTone>,
) -> Result<SessionStep, String> {
    let view = work.request.view;
    if !work.request.ticket.current() || !owner_visible(view.hwnd) {
        return Ok(SessionStep::Switch(None));
    }
    let hwnd = HWND(view.hwnd as _);
    let gpu = Gpu::acquire(hwnd)?;
    let shader = glass_ps::GlassPs::new(&gpu.device, &gpu.context)?;
    let (w, h) = view.crop.panel;
    let presenter = Presenter::bind(&gpu.device, hwnd, w, h, false)?;
    // Do not begin a session if a hide arrived during slow GPU setup.
    if let Ok(next) = commands.try_recv() {
        return Ok(SessionStep::Switch(next));
    }
    if !work.request.ticket.current() || !owner_visible(view.hwnd) {
        return Ok(SessionStep::Switch(None));
    }
    let surface_ink = shader.surface_ink(held_ink)?;
    let adapt = view.optics.adapts_ink();
    if adapt && held_ink.is_some() { surface_ink.requalify_placement(); }
    let mut source = source::Capture::new(&gpu, view, &work.request.ticket).map_err(|e| format!("start: {e}"))?;
    let mut size = (w, h);
    let mut deadline = after(Duration::from_secs(2));
    let mut refresh_after_resize = false;
    let mut palette = Watch::default();
    let pulse = if adapt { tick(palette::PULSE) } else { never() };
    let idle = never();
    let permission = tick(Duration::from_millis(80));
    loop {
        let colors = if palette.active() { &pulse } else { &idle };
        crossbeam_channel::select_biased! {
            recv(commands) -> next => {
                let Some(next) = next.ok().flatten() else { return Ok(SessionStep::Switch(None)) };
                if (next.request.view.monitor, next.request.view.crop.display, next.request.view.hwnd)
                    != (view.monitor, view.crop.display, view.hwnd) {
                    return Ok(SessionStep::Switch(Some(next)));
                }
                *work = next;
                // Never reuse a pending vote for the old crop. The GPU command
                // stream orders reuse of the one-byte staging buffer.
                palette = Watch::default();
                if adapt { surface_ink.requalify_placement(); }
                // Exclusion can leave the monitor feed unchanged on resize.
                // Allow two 60 Hz frames for an active display. On a still
                // desktop request a new WGC frame without rebuilding DComp.
                refresh_after_resize = true;
                deadline = after(if view.optics == LauncherOptics::Liquid {
                    Duration::from_millis(34)
                } else {
                    Duration::from_millis(240)
                });
            }
            recv(permission) -> _ => {
                if !display_allowed() { return Err("display permission withdrawn".into()); }
            }
            recv(deadline) -> _ => {
                if refresh_after_resize && work.request.ticket.current() {
                    if view.optics != LauncherOptics::Liquid {
                        return Ok(SessionStep::Refresh(surface_ink.tone()));
                    }
                    drop(source);
                    source = source::Capture::new(&gpu, work.request.view, &work.request.ticket)
                        .map_err(|e| format!("resize capture: {e}"))?;
                    refresh_after_resize = false;
                    deadline = after(Duration::from_secs(2));
                    continue;
                }
                return Err("no fresh frame".into());
            }
            recv(source.closed) -> _ => return Err("display closed".into()),
            recv(colors) -> _ => {
                if !owner_visible(view.hwnd) || !work.request.ticket.current() {
                    return Ok(SessionStep::Switch(None));
                }
                if !capture_excluded(view.hwnd) {
                    return Err("launcher lost capture exclusion".into());
                }
                if view.optics == LauncherOptics::Liquid {
                    palette.update_liquid(&shader, &surface_ink, &work.request.ticket, Instant::now())?;
                } else {
                    refresh_ink(&gpu, &presenter, &shader, &surface_ink, &work.request.ticket, &mut palette, view.hwnd)?;
                }
            }
            recv(source.frames) -> event => {
                if !display_allowed() { return Err("display permission withdrawn".into()); }
                event.map_err(|_| "frame notification closed")?;
                let Some(frame) = source.acquire().map_err(|e| format!("frame: {e}"))? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| format!("timestamp: {e}"))?;
                if !owner_visible(view.hwnd) {
                    return Ok(SessionStep::Switch(None));
                }
                if !capture_excluded(view.hwnd) {
                    return Err("launcher lost capture exclusion".into());
                }
                if !work.request.ticket.accepts(stamp.Duration) || (adapt && !palette.fresh_frame(stamp.Duration)) {
                    frame.Close().map_err(|e| format!("release: {e}"))?;
                    continue;
                }
                let current = work.request.view;
                if size != current.crop.panel {
                    size = current.crop.panel;
                    presenter.resize(size.0, size.1)?;
                }
                let texture = source.texture(&frame).map_err(|e| format!("surface: {e}"))?;
                render(&gpu, &presenter, &shader, &surface_ink, current, &texture)?;
                drop(texture);
                frame.Close().map_err(|e| format!("release: {e}"))?;
                if !display_allowed() { return Err("display permission withdrawn".into()); }
                if !work.request.ticket.current() {
                    continue;
                }
                presenter.present()?;
                if work.request.ticket.pending() {
                    unsafe { presenter.dcomp.WaitForCommitCompletion() }
                        .map_err(|e| format!("commit: {e}"))?;
                    deadline = never();
                    refresh_after_resize = false;
                    let ink = surface_ink.tone().ok_or("missing optical ink")?;
                    if !work.request.ticket.acknowledge(ink) {
                        continue;
                    }
                    crate::logging::info(&format!(
                        "[gpui] launcher material={:?} refracting lens presented {}x{}px dpi={} lower-tree cursor=off profile={:?}",
                        current.background, size.0, size.1, current.dpi, current.optics
                    ));
                }
                if adapt { palette.note_frame(stamp.Duration, Instant::now()); }
            }
        }
    }
}

fn refresh_ink(
    gpu: &Gpu,
    presenter: &Presenter,
    shader: &glass_ps::GlassPs,
    surface: &glass_ps::SurfaceInk,
    ticket: &Ticket,
    watch: &mut Watch,
    owner: isize,
) -> Result<(), String> {
    let now = Instant::now();
    let Some(held) = surface.tone() else { return Ok(()) };
    if let Some((cover, since)) = watch.handoff {
        if ticket.protected_by(cover) {
            // GPUI submitted the opaque cover before its next-frame callback.
            // Wait for the compositor only on this rare handoff and on this
            // worker, never in the input or drawing thread.
            if unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } < 0 {
                return Err("opaque ink handoff was not flushed".into());
            }
            if !ticket.protected_by(cover) { return Ok(()) }
            if !owner_visible(owner) || !capture_excluded(owner) {
                return Err("launcher retired or lost exclusion during ink handoff".into());
            }
            let target = material_target(gpu, presenter)?;
            shader.redraw_retained(&target, cover.tone())?;
            drop(target);
            presenter.present()?;
            unsafe { presenter.dcomp.WaitForCommitCompletion() }
                .map_err(|e| format!("ink handoff commit: {e}"))?;
            if !owner_visible(owner) || !capture_excluded(owner) {
                return Err("launcher retired or lost exclusion before ink reveal".into());
            }
            if ticket.reveal_covered(cover) {
                surface.set_tone(cover.tone());
                watch.switched(Instant::now());
            }
        } else if now.duration_since(since) >= palette::COVER_TIMEOUT
            && ticket.cancel_unpainted(cover, held) {
            // Rendering stalled; lower tree is still paired with old ink.
            watch.switched(now);
        }
        return Ok(());
    }
    if let Some(probe) = watch.pending {
        if now.duration_since(probe.queued) >= palette::PROBE_TIMEOUT {
            watch.pending.take();
        } else if let Some(result) = shader.poll_ink_probe(surface)? {
            watch.hint(result, held, now);
        }
    }
    if let Some(next) = watch.ready(now)
        && let Some(cover) = ticket.arm_cover(next) {
        watch.handoff = Some((cover, now));
        return Ok(());
    }
    if watch.start_probe(now) { shader.queue_ink_probe(surface)?; }
    Ok(())
}

fn render(
    gpu: &Gpu,
    presenter: &Presenter,
    shader: &glass_ps::GlassPs,
    surface_ink: &glass_ps::SurfaceInk,
    view: View,
    source: &ID3D11Texture2D,
) -> Result<(), String> {
    let crop = view.crop;
    let (w, h) = crop.size();
    let region = D3D11_BOX {
        left: crop.left,
        top: crop.top,
        right: crop.left + w,
        bottom: crop.top + h,
        front: 0,
        back: 1,
    };
    let target = material_target(gpu, presenter)?;
    let look = profile_look(view.background, view.optics).ok_or("opaque style")?;
    let draw = shader.draw_with_surface_ink(
        source,
        Some(&region),
        crop.size(),
        crop.panel,
        crop.panel,
        0,
        crop.pad,
        CORNER_RADIUS,
        view.dpi as f32 / 96.0,
        &look,
        &target,
        Some(surface_ink),
    );
    shader.unbind();
    draw
}

pub(super) fn material_target(gpu: &Gpu, presenter: &Presenter) -> Result<ID3D11RenderTargetView, String> {
    let back: ID3D11Texture2D =
        unsafe { presenter.swapchain.GetBuffer(0) }.map_err(|e| format!("buffer: {e}"))?;
    let mut target = None;
    unsafe {
        gpu.device
            .CreateRenderTargetView(&back, None, Some(&mut target))
    }
    .map_err(|e| format!("target: {e}"))?;
    target.ok_or_else(|| "empty target".into())
}

pub(super) fn classic_unfolded_look() -> glass_ps::Look {
    profile_look(PanelBackground::Glass, LauncherOptics::ClassicUnfolded)
        .expect("Glass always has an optical preset")
}

/// Shared by the Launcher, Dock strip and picker, and AppBar popovers.
/// Preserve the screen registration of the center, even on a resize.
pub(super) fn liquid_look() -> glass_ps::Look {
    glass_ps::Look {
        bezel: 0.44,
        max_bezel: 24.0,
        zoom: 1.0,
        blur: 0.55,
        dispersion: 0.018,
        saturate: 1.06,
        rim: 0.24,
        rim_width: 0.58,
        liquid: true,
        ..classic_unfolded_look()
    }
}

fn profile_look(background: PanelBackground, optics: LauncherOptics) -> Option<glass_ps::Look> {
    if optics == LauncherOptics::Liquid {
        return (background == PanelBackground::Glass).then(liquid_look);
    }
    let mut look = launcher_look(background)?;
    look.classic_corner = matches!(optics, LauncherOptics::ClassicCorner | LauncherOptics::ClassicUnfolded);
    look.classic_unfolded = optics == LauncherOptics::ClassicUnfolded;
    look.live_ink = optics.adapts_ink();
    Some(look)
}

fn launcher_look(background: PanelBackground) -> Option<glass_ps::Look> {
    if background != PanelBackground::Glass {
        return None;
    }
    // The WebView launcher before #706 called this exact constructor in
    // Engine::present_shader. Keep its Snell bend, shoulder, center detail,
    // subtle dispersion and light. The historical tint is off; the sharper
    // shoulder now shares the body’s 2-DIP softness.
    let mut look = glass_ps::Look::clear([0.; 4]);
    look.rim_frost = 1.;
    look.balance_frost = true;
    look.shadow[0] = 0.; // same-HWND client has no outside shadow bounds
    Some(look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_launcher_material_reserves_the_slot_before_send_and_until_the_last_work_drops() {
        let slot = LowerSlot::default();
        assert!(!slot.occupied());
        let queued = slot.reserve();
        assert!(slot.occupied());
        let newer = slot.reserve();
        drop(queued);
        assert!(slot.occupied());
        let refreshing = newer;
        assert!(slot.occupied());
        drop(refreshing);
        assert!(!slot.occupied());
    }

    #[test]
    fn gpui_launcher_material_consent_cannot_be_inherited_from_other_surfaces() {
        assert!(monitor_preview_allowed(Some("allow-monitor-capture")));
        for value in [None, Some(""), Some("1"), Some("allow-foreground-window-capture")] {
            assert!(!monitor_preview_allowed(value));
        }
        assert!(!requested(PanelBackground::Glass, false));
    }

    #[test]
    fn gpui_classic_corner_profile_is_exact_and_does_not_grant_capture() {
        use LauncherOptics::*;
        use PanelBackground::*;
        assert_eq!(LauncherOptics::parse(None), Liquid);
        assert!(profile_look(Acrylic, Liquid).is_none());
        let lens = profile_look(Glass, Liquid).unwrap();
        assert!(lens.liquid && lens.live_ink && lens.classic_unfolded);
        assert_eq!(lens.zoom, 1.);
        assert!(lens.blur < 1.);
        for value in [Some(""), Some("depth-preview"), Some("Classic-Corner")] {
            assert_eq!(LauncherOptics::parse(value), OpticalBaseline);
        }
        let selected = LauncherOptics::parse(Some("classic-corner"));
        assert_eq!(selected, ClassicCorner);
        assert!(!requested(Glass, false));
        assert!(profile_look(Acrylic, selected).is_none());
        assert!(!profile_look(Glass, OpticalBaseline).unwrap().classic_corner);
        let look = profile_look(Glass, selected).unwrap();
        assert!(look.classic_corner && look.balance_frost && !look.classic_unfolded && !look.live_ink);
        let unfolded = LauncherOptics::parse(Some("classic-unfolded"));
        assert_eq!(unfolded, ClassicUnfolded);
        assert!(profile_look(Acrylic, unfolded).is_none());
        assert!(!requested(Glass, false));
        let unfolded = profile_look(Glass, unfolded).unwrap();
        assert!(unfolded.classic_corner && unfolded.classic_unfolded && unfolded.balance_frost && unfolded.live_ink);
        assert_eq!((unfolded.zoom, unfolded.blur, unfolded.light, unfolded.tint),
                   (look.zoom, look.blur, look.light, look.tint));
        assert_eq!(look.tint, [0.; 4]);
        assert_eq!(look.shadow[0], 0.);
        assert_eq!((look.depth, look.zoom, look.blur, look.light, look.rim), (2.4, 1.03, 2., -135., 0.25));
    }

    #[test]
    fn gpui_optical_launcher_preserves_historical_optics_without_a_panel_wash() {
        use PanelBackground::*;
        assert!(!requested(Acrylic, true));
        assert!(!requested(Glass, false));
        for panel in [Black, White, Acrylic] {
            assert!(launcher_look(panel).is_none());
        }
        let lens = launcher_look(Glass).unwrap();
        assert_eq!(lens.tint, [0.; 4]);
        assert_eq!((lens.depth, lens.bezel, lens.max_bezel), (2.4, 0.421, 44.));
        assert_eq!((lens.blur, lens.zoom, lens.dispersion), (2., 1.03, 0.05));
        assert_eq!((lens.saturate, lens.lum, lens.contrast), (1.32, 1., 1.));
        assert_eq!((lens.rim, lens.rim_width, lens.shade), (0.25, 0.35, 0.03));
        assert_eq!((lens.rim_frost, lens.light), (1., -135.));
        assert!(lens.balance_frost);
        assert_eq!(lens.shadow[0], 0.);
        assert_eq!(CORNER_RADIUS, 16.);
    }
}
