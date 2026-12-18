//! Opt-in Dock optics. One nonactivating HWND; two independent rounded
//! sheets in one transparent lower DirectComposition frame. Display capture
//! is separately authorized in Settings. All frames stay on the local GPU;
//! only checked, padded sheet crops reach the lens shader.
mod paint;
use super::{
    BLUR_PAD, Gpu, HWND, Presenter,
    external::{Rect, own_windows_excluded},
    glass_ps::InkTone,
    launcher::{
        self,
        gate::Ticket,
        geometry::Crop,
        source::{Capture, Display},
    },
};
use crate::overlay::gpui_host::native_dock;
use crossbeam_channel::{Receiver, Sender, after, bounded, never, tick};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::Graphics::{
    Direct3D11::{D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Texture2D},
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::GetClientRect,
    },
};

static DISPLAY_CONSENT: AtomicBool = AtomicBool::new(false);
const WAIT: Duration = Duration::from_secs(2);

pub(crate) fn set_display_consent(allowed: bool) {
    if DISPLAY_CONSENT.swap(allowed, Ordering::AcqRel) != allowed {
        native_dock::wake_if_open();
    }
}

pub(crate) fn explicitly_enabled() -> bool {
    DISPLAY_CONSENT.load(Ordering::Acquire)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Sheet {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

impl Sheet {
    fn inside(self, size: (u32, u32)) -> bool {
        self.w != 0
            && self.h != 0
            && self
                .x
                .checked_add(self.w)
                .is_some_and(|right| right <= size.0)
            && self
                .y
                .checked_add(self.h)
                .is_some_and(|bottom| bottom <= size.1)
    }
    fn at(self, origin: (i32, i32)) -> Option<Rect> {
        let x = origin.0.checked_add(i32::try_from(self.x).ok()?)?;
        let y = origin.1.checked_add(i32::try_from(self.y).ok()?)?;
        Some(Rect {
            l: x,
            t: y,
            r: x.checked_add(i32::try_from(self.w).ok()?)?,
            b: y.checked_add(i32::try_from(self.h).ok()?)?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Plane {
    sheet: Sheet,
    crop: Crop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Geometry {
    size: (u32, u32),
    dpi: u32,
    planes: [Option<Plane>; 2],
}

impl Geometry {
    fn measure(
        size: (u32, u32),
        dpi: u32,
        sheets: [Option<Sheet>; 2],
        origin: (i32, i32),
        source: Rect,
    ) -> Option<Self> {
        let strip = sheets[0]?;
        if dpi == 0
            || !strip.inside(size)
            || sheets[1].is_some_and(|p| {
                !p.inside(size) || p.y.checked_add(p.h).is_none_or(|bottom| bottom >= strip.y)
            })
        {
            return None;
        }
        let pad = u32::try_from((u64::from(BLUR_PAD) * u64::from(dpi)).div_ceil(96)).ok()?;
        let mut planes = [None, None];
        for (i, sheet) in sheets.into_iter().enumerate() {
            let Some(s) = sheet else { continue };
            let Rect { l: x, t: y, .. } = s.at(origin)?;
            let crop = Crop::measure(
                (source.l, source.t, source.r, source.b),
                (x, y, s.w as i32, s.h as i32),
                pad,
            )?;
            planes[i] = Some(Plane { sheet: s, crop });
        }
        Some(Self { size, dpi, planes })
    }

    fn source_areas(self, source: Rect) -> Option<[Option<Rect>; 2]> {
        let mut areas = [None, None];
        for (i, plane) in self.planes.into_iter().enumerate() {
            if let Some(Plane { crop, .. }) = plane {
                let (w, h) = crop.size();
                areas[i] = Some(
                    Sheet {
                        x: crop.left,
                        y: crop.top,
                        w,
                        h,
                    }
                    .at((source.l, source.t))?,
                );
            }
        }
        Some(areas)
    }
}

#[cfg(test)]
pub(crate) fn placement_test_crops(
    size: (u32, u32),
    dpi: u32,
    sheets: [Option<Sheet>; 2],
    origin: (i32, i32),
    (l, t, r, b): (i32, i32, i32, i32),
) -> Option<[Option<(i32, i32, i32, i32)>; 2]> {
    let source = Rect { l, t, r, b };
    let geometry = Geometry::measure(size, dpi, sheets, origin, source)?;
    Some(
        geometry
            .source_areas(source)?
            .map(|r| r.map(|r| (r.l, r.t, r.r, r.b))),
    )
}

/// Public status categories contain no title, path or window identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Declined(pub(crate) &'static str);

impl Declined {
    pub(crate) const CONSENT_OFF: Self = Self("display capture not allowed in Settings");
    pub(crate) const PLACEMENT: Self = Self("waiting for matching Dock placement");
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Plan {
    hwnd: isize,
    epoch: u32,
    origin: (i32, i32),
    geometry: Geometry,
    display: Display,
    areas: [Rect; 2],
}

impl Plan {
    pub(crate) fn measure(
        hwnd: isize,
        epoch: u32,
        size: (u32, u32),
        dpi: u32,
        sheets: [Option<Sheet>; 2],
    ) -> Result<Self, Declined> {
        capture_policy(hwnd, epoch)?;
        let origin = physical_client(hwnd, size, dpi).ok_or(Declined::PLACEMENT)?;
        let display = Display::measure(hwnd).ok_or(Declined("Dock display unavailable"))?;
        let geometry = Geometry::measure(size, dpi, sheets, origin, display.rect)
            .ok_or(Declined::PLACEMENT)?;
        let [strip_area, picker_area] = geometry
            .source_areas(display.rect)
            .ok_or(Declined::PLACEMENT)?;
        let strip_area = strip_area.ok_or(Declined::PLACEMENT)?;
        let areas = [strip_area, picker_area.unwrap_or(strip_area)];
        if !own_windows_excluded(&areas, Some(hwnd)) {
            return Err(Declined("a Nex window overlaps the Dock sample"));
        }
        Ok(Self {
            hwnd,
            epoch,
            origin,
            geometry,
            display,
            areas,
        })
    }

    fn valid(self) -> bool {
        capture_policy(self.hwnd, self.epoch).is_ok()
            && physical_client(self.hwnd, self.geometry.size, self.geometry.dpi)
                == Some(self.origin)
            && Display::measure(self.hwnd) == Some(self.display)
            && own_windows_excluded(&self.areas, None)
    }

    /// Same window, presentation and display. Origin, size and sheet crops may
    /// move; the live capture and composition target survive that in place.
    fn same_surface(self, other: Self) -> bool {
        self.hwnd == other.hwnd && self.epoch == other.epoch && self.display == other.display
    }
}

fn physical_client(hwnd: isize, size: (u32, u32), dpi: u32) -> Option<(i32, i32)> {
    let mut box_ = RECT::default();
    let mut origin = POINT { x: 0, y: 0 };
    (unsafe {
        GetDpiForWindow(hwnd as _) == dpi
            && GetClientRect(hwnd as _, &mut box_) != 0
            && ClientToScreen(hwnd as _, &mut origin) != 0
    } && (box_.right, box_.bottom) == (size.0 as i32, size.1 as i32))
        .then_some((origin.x, origin.y))
}

fn capture_policy(hwnd: isize, epoch: u32) -> Result<(), Declined> {
    if !explicitly_enabled() {
        return Err(Declined::CONSENT_OFF);
    }
    if !native_dock::glass_owner(hwnd, epoch) {
        return Err(Declined::PLACEMENT);
    }
    if !launcher::capture_excluded(hwnd) {
        return Err(Declined("Dock capture exclusion not confirmed"));
    }
    if !super::enabled() {
        return Err(Declined("refraction disabled"));
    }
    if let Some(reason) = crate::overlay::bar::native::acrylic_refusal(hwnd) {
        return Err(Declined(reason));
    }
    Ok(())
}

struct Show {
    /// Latest plan the owner measured. The worker re-reads it on every frame,
    /// pulse and wake so a resize or picker change reuses the running capture
    /// instead of tearing the optical surface down and falling back to solid.
    plan: Mutex<Plan>,
    strip: Ticket,
    picker: Mutex<Option<Ticket>>,
    /// Poked when the owner publishes a new plan, so a re-clip is composed
    /// from the retained desktop image instead of waiting for Windows to
    /// emit another captured frame (a static desktop emits none).
    wake: Sender<()>,
    pending_teardown: Arc<AtomicBool>,
}

impl Show {
    fn plan(&self) -> Plan {
        *self.plan.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn tickets(&self) -> [Option<Ticket>; 2] {
        [
            Some(self.strip.clone()),
            self.picker.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        ]
    }
    fn fail(&self) {
        self.strip.fail();
        if let Some(ticket) = self.picker.lock().unwrap_or_else(|p| p.into_inner()).take() {
            ticket.fail();
        }
    }
    fn failed(&self) -> bool {
        self.strip.failed()
            || self
                .picker
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .is_some_and(Ticket::failed)
    }
    fn retire(&self) {
        self.strip.retire();
        if let Some(ticket) = self.picker.lock().unwrap_or_else(|p| p.into_inner()).take() {
            ticket.retire();
        }
    }
    /// Publish a new geometry for the same surface. A picker that appears gets
    /// its own receipt; an already-live strip receipt stays live throughout.
    fn update(&self, next: Plan) {
        *self.plan.lock().unwrap_or_else(|p| p.into_inner()) = next;
        let mut picker = self.picker.lock().unwrap_or_else(|p| p.into_inner());
        if next.geometry.planes[1].is_none() {
            *picker = None;
        } else if picker.is_none()
            && let Some(stamp) = launcher::now_qpc()
        {
            *picker = Some(Ticket::new(stamp));
        }
        drop(picker);
        // A full channel already holds a wake, which reads this latest plan.
        let _ = self.wake.try_send(());
    }
}

struct Work(Arc<Show>);

impl Drop for Work {
    fn drop(&mut self) {
        // Destroy the lower tree AND the window capture before this fence;
        // a fallback must not try to bind the same DComp slot while occupied.
        self.0.pending_teardown.store(false, Ordering::Release);
        native_dock::wake_if_open();
    }
}

#[derive(Default)]
pub(crate) struct Glass {
    plan: Option<Plan>,
    current: Option<Arc<Show>>,
    retiring: Option<Arc<AtomicBool>>,
    sender: Option<Sender<Option<Work>>>,
    wake: Option<Sender<()>>,
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct Face {
    pub(crate) live: Option<InkTone>,
}

impl Glass {
    pub(crate) fn select(&mut self, next: Option<Plan>) {
        if self.plan == next {
            return;
        }
        let same_surface = matches!((self.plan, next), (Some(a), Some(b)) if a.same_surface(b));
        if !same_surface {
            self.stop();
            self.plan = next;
            return;
        }
        self.plan = next;
        if let (Some(show), Some(plan)) = (&self.current, next) {
            // Geometry-only change while the optical surface is live: the
            // worker re-clips its composite on the next captured frame. The
            // strip receipt stays live, so there is no fallback frame.
            show.update(plan);
        } else {
            // Still starting or waiting to retry on this geometry.
            self.unavailable = false;
        }
    }

    pub(crate) fn stop(&mut self) {
        self.plan = None;
        self.unavailable = false;
        if let Some(show) = self.current.take() {
            show.retire();
            self.retiring = Some(show.pending_teardown.clone());
            if let Some(sender) = &self.sender {
                // Queue already has a Work at most; a retired Work may never
                // start. No blocking send from drawing or input handlers.
                let _ = sender.try_send(None);
            }
        }
    }

    pub(crate) fn wants_lens(&self) -> bool {
        self.plan.is_some()
            && !self.unavailable
            && !self.current.as_ref().is_some_and(|r| r.failed())
    }

    pub(crate) fn busy(&self) -> bool {
        self.retiring
            .as_ref()
            .is_some_and(|a| a.load(Ordering::Acquire))
            || self
                .current
                .as_ref()
                .is_some_and(|r| r.pending_teardown.load(Ordering::Acquire))
    }

    pub(crate) fn startable(&self) -> Option<Plan> {
        if self.wants_lens() && self.current.is_none() && !self.busy() {
            self.plan
        } else {
            None
        }
    }

    /// Reject only the current start, never a successor or a live lens.
    /// The owner repaints so a lost next-frame qualification cannot leave
    /// the Dock solid waiting for an unrelated foreground/model event.
    pub(crate) fn decline(&mut self, plan: Plan) -> bool {
        if self.startable() != Some(plan) {
            return false;
        }
        self.unavailable = true;
        true
    }

    pub(crate) fn start(&mut self, plan: Plan) -> bool {
        if self.startable() != Some(plan) {
            return false;
        }
        if !plan.valid() {
            return self.decline(plan);
        }
        let Some(stamp) = launcher::now_qpc() else {
            return self.decline(plan);
        };
        if self.sender.is_none() {
            // At most a canceled show and a hide command can be pending.
            let (sender, rx) = bounded(2);
            let (wake, wake_rx) = bounded(1);
            if std::thread::Builder::new()
                .name("gpui-dock-material".into())
                .spawn(move || worker(rx, wake_rx))
                .is_err()
            {
                return self.decline(plan);
            }
            self.sender = Some(sender);
            self.wake = Some(wake);
        }
        let show = Arc::new(Show {
            plan: Mutex::new(plan),
            strip: Ticket::new(stamp),
            picker: Mutex::new(plan.geometry.planes[1].map(|_| Ticket::new(stamp))),
            wake: self.wake.clone().expect("wake sender exists with the worker"),
            pending_teardown: Arc::new(AtomicBool::new(true)),
        });
        let result = self
            .sender
            .as_ref()
            .unwrap()
            .try_send(Some(Work(show.clone())));
        if result.is_ok() {
            self.current = Some(show);
        } else {
            self.unavailable = true;
        }
        true
    }

    pub(crate) fn faces(&self) -> [Face; 2] {
        let Some(show) = self.current.as_ref() else { return [Face::default(), Face::default()] };
        let picker = show.picker.lock().unwrap_or_else(|p| p.into_inner()).clone();
        [
            Face { live: show.strip.ink() },
            Face { live: picker.as_ref().and_then(Ticket::ink) },
        ]
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        self.stop();
    }
}

fn worker(commands: Receiver<Option<Work>>, wake: Receiver<()>) {
    let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
    for work in commands.iter().flatten() {
        if !work.0.strip.current() {
            continue;
        }
        let result = if initialized {
            run(&commands, &wake, &work.0)
        } else {
            Err("cannot initialize WinRT".into())
        };
        if let Err(error) = result {
            work.0.fail();
            if work.0.strip.failed() {
                crate::logging::warn(&format!(
                    "[gpui] Dock optical surface unavailable: {error}; retaining fallback"
                ));
            }
        }
    }
    if initialized {
        unsafe { RoUninitialize() };
    }
}

/// A GPU copy of the last accepted desktop frame. Windows emits no new
/// capture frame while the desktop is static (the hovering Dock is excluded
/// from capture), so a geometry the owner publishes between frames is
/// re-clipped from this image instead of waiting for unrelated screen change.
fn desktop_texture(device: &ID3D11Device, size: (u32, u32)) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        ..Default::default()
    };
    let mut out = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }
        .map_err(|e| format!("Dock retained desktop texture: {e}"))?;
    out.ok_or_else(|| "missing Dock retained desktop texture".into())
}

/// Read the geometry the owner published. `None` when it matches what is
/// already presented or has not settled yet; an error when the surface
/// identity changed or a placement stayed invalid long enough to fail open.
fn geometry_change(
    show: &Show, applied: Plan, stale: &mut Option<Instant>,
) -> Result<Option<Plan>, String> {
    let desired = show.plan();
    if desired == applied {
        return Ok(None);
    }
    if !desired.same_surface(applied) {
        return Err("Dock surface changed during presentation".into());
    }
    if !desired.valid() {
        let since = *stale.get_or_insert_with(Instant::now);
        if since.elapsed() > Duration::from_millis(600) {
            return Err("Dock placement stayed stale".into());
        }
        return Ok(None);
    }
    *stale = None;
    Ok(Some(desired))
}

/// Same capture, same composition target: only the crops and maybe the
/// swapchain size change, so the new frame replaces the old one without an
/// empty optical surface in between. While the replacement is composed the
/// finished frame stays registered to the screen (visual offset), so a
/// window resize never shows the old picture in the wrong place. Returns
/// whether an offset is held for `render` to clear.
fn retarget(
    gpu: &Gpu,
    presenter: &Presenter,
    paint: &mut paint::Composite,
    applied: &mut Plan,
    size: &mut (u32, u32),
    desired: Plan,
) -> Result<bool, String> {
    let (nw, nh) = desired.geometry.size;
    let (dx, dy) = (
        (applied.origin.0 - desired.origin.0) as f32,
        (applied.origin.1 - desired.origin.1) as f32,
    );
    let held = dx != 0. || dy != 0.;
    if held {
        // First, before anything slow: the finished frame stays on the same
        // screen pixels while the replacement is composed.
        presenter.offset(dx, dy)?;
    }
    let next = paint::Composite::new(&gpu.device, &gpu.context, desired.geometry)?;
    if (nw, nh) != *size {
        presenter.resize(nw, nh)?;
    }
    *paint = next;
    *size = (nw, nh);
    *applied = desired;
    Ok(held)
}

/// Present the composed frame and acknowledge any receipt that was waiting
/// for it. Returns whether a receipt was acknowledged.
fn render(
    presenter: &Presenter,
    show: &Show,
    paint: &paint::Composite,
    applied: &Plan,
    size: (u32, u32),
    held: bool,
) -> Result<bool, String> {
    if !show.strip.current() {
        return Err("source changed during draw".into());
    }
    if held {
        presenter.offset(0., 0.)?;
    }
    paint.present(presenter)?;
    let tickets = show.tickets();
    if !tickets.iter().flatten().any(Ticket::pending) {
        return Ok(false);
    }
    unsafe { presenter.dcomp.WaitForCommitCompletion() }
        .map_err(|e| format!("first optical frame commit: {e}"))?;
    if !show.strip.current() {
        return Err("source changed after commit".into());
    }
    paint.acknowledge(&tickets)?;
    native_dock::wake_if_open();
    let (w, h) = size;
    crate::logging::info(&format!(
        "[gpui] Dock live Glass presented {w}x{h}px dpi={} picker={} source=display-backdrop cursor=off",
        applied.geometry.dpi, applied.geometry.planes[1].is_some(),
    ));
    Ok(true)
}

fn run(commands: &Receiver<Option<Work>>, wake: &Receiver<()>, show: &Show) -> Result<(), String> {
    let mut applied = show.plan();
    let eligible = || show.strip.current() && show.plan().valid();
    if !eligible() {
        return Err("owner or source changed before preparation".into());
    }
    let gpu = Gpu::acquire(HWND(applied.hwnd as _))?;
    let mut paint = paint::Composite::new(&gpu.device, &gpu.context, applied.geometry)?;
    let mut size = applied.geometry.size;
    let display = applied.display.rect.size().ok_or("Dock display is empty")?;
    let retained = desktop_texture(&gpu.device, display)?;
    if !eligible() {
        return Err("owner or source changed before binding".into());
    }
    let presenter = Presenter::bind(&gpu.device, HWND(applied.hwnd as _), size.0, size.1, false)?;
    let source = Capture::for_display(&gpu, applied.display.monitor, display, eligible)
        .map_err(|e| format!("display capture could not start: {e}"))?;
    let mut timeout = after(WAIT);
    let pulse = tick(Duration::from_millis(40));
    let mut accepted = 0;
    // A geometry the owner measured before its window settled can be stale by
    // the time its frame arrives. Skip those instead of tearing the optical
    // surface down; a placement that stays stale still fails open.
    let mut stale: Option<Instant> = None;
    // Compose a published geometry from the retained desktop image, so a
    // picker opening or closing on a static desktop is re-clipped at once
    // instead of waiting for Windows to emit an unrelated frame.
    let reclip = |paint: &mut paint::Composite,
                  applied: &mut Plan,
                  size: &mut (u32, u32),
                  stale: &mut Option<Instant>|
     -> Result<bool, String> {
        let Some(desired) = geometry_change(show, *applied, stale)? else { return Ok(false) };
        let held = retarget(&gpu, &presenter, paint, applied, size, desired)?;
        paint.draw(&retained)?;
        render(&presenter, show, paint, applied, *size, held)
    };
    loop {
        crossbeam_channel::select_biased! {
            // Only a Stop can be sent while this lower tree owns its slot.
            // Do not consume a new Work here.
            recv(commands) -> _ => return Ok(()),
            recv(timeout) -> _ => return Err("no fresh display frame".into()),
            recv(source.closed) -> _ => return Err("display capture closed".into()),
            recv(pulse) -> _ => {
                if !show.strip.current() { return Err("owner, display, consent or capture exclusion changed".into()) }
                paint.vote(&show.tickets())?;
                if reclip(&mut paint, &mut applied, &mut size, &mut stale)? {
                    timeout = never();
                }
            }
            recv(wake) -> _ => {
                if !show.strip.current() { return Err("owner, display, consent or capture exclusion changed".into()) }
                if reclip(&mut paint, &mut applied, &mut size, &mut stale)? {
                    timeout = never();
                }
            }
            recv(source.frames) -> ready => {
                ready.map_err(|_| "capture frame channel closed")?;
                if !show.strip.current() { return Err("owner, display, consent or capture exclusion changed".into()); }
                let Some(frame) = source.acquire().map_err(|e| e.to_string())? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| e.to_string())?.Duration;
                if stamp <= accepted || !show.strip.accepts(stamp) {
                    frame.Close().map_err(|e| e.to_string())?;
                    continue;
                }
                let texture = source.texture(&frame).map_err(|e| e.to_string())?;
                unsafe {
                    gpu.context.CopySubresourceRegion(&retained, 0, 0, 0, 0, &texture, 0, None)
                };
                let staged = match geometry_change(show, applied, &mut stale) {
                    Ok(Some(desired)) => {
                        retarget(&gpu, &presenter, &mut paint, &mut applied, &mut size, desired)
                    }
                    Ok(None) => Ok(false),
                    Err(error) => Err(error),
                };
                let held = match staged {
                    Ok(held) => held,
                    Err(error) => {
                        let _ = frame.Close();
                        return Err(error);
                    }
                };
                paint.draw(&texture)?;
                drop(texture);
                frame.Close().map_err(|e| e.to_string())?;
                if render(&presenter, show, &paint, &applied, size, held)? {
                    timeout = never();
                }
                paint.note_frame(stamp, Instant::now());
                accepted = stamp;
            }
        }
    }
}

#[cfg(test)]
mod in_place_tests {
    use super::*;

    fn plan(epoch: u32, with_picker: bool) -> Plan {
        let source = Rect { l: 0, t: 0, r: 1920, b: 1080 };
        let strip = Sheet { x: 20, y: 128, w: 200, h: 56 };
        let picker = with_picker.then_some(Sheet { x: 0, y: 0, w: 320, h: 120 });
        let origin = (200, 400);
        let geometry = Geometry::measure((320, 184), 96, [Some(strip), picker], origin, source)
            .expect("valid Dock geometry");
        Plan {
            hwnd: 11,
            epoch,
            origin,
            geometry,
            display: Display { monitor: 7, rect: source },
            areas: [source, source],
        }
    }

    #[test]
    fn geometry_changes_reuse_the_surface_but_a_new_window_or_epoch_does_not() {
        let strip = plan(2, false);
        let with_picker = plan(2, true);
        assert!(strip.same_surface(with_picker));
        assert_ne!(strip, with_picker);
        assert!(!strip.same_surface(plan(3, false)));
        assert!(!strip.same_surface(Plan { hwnd: 12, ..strip }));
    }

    #[test]
    fn an_appearing_picker_takes_its_own_receipt_without_retiring_the_strip() {
        let strip_only = plan(2, false);
        let show = Show {
            plan: Mutex::new(strip_only),
            strip: Ticket::new(0),
            picker: Mutex::new(None),
            wake: bounded(1).0,
            pending_teardown: Arc::new(AtomicBool::new(false)),
        };
        show.update(plan(2, true));
        let picker = show.picker.lock().unwrap().clone().expect("picker receipt");
        assert!(show.strip.pending());
        assert!(picker.pending());
        assert!(show.strip.current());
        show.update(strip_only);
        assert!(show.picker.lock().unwrap().is_none());
        show.strip.fail();
        assert!(show.failed());
    }
}
