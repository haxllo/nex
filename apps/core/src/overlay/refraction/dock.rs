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
        self, PaletteCover,
        gate::{InkFrame, Ticket},
        geometry::Crop,
        source::Capture,
    },
};
use crate::overlay::gpui_host::native_dock;
use crossbeam_channel::{Receiver, Sender, after, bounded, never, tick};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Graphics::Capture::{GraphicsCaptureItem, GraphicsCaptureSession},
    Win32::{
        Graphics::Gdi::HMONITOR,
        System::WinRT::{
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
        },
    },
    core::factory,
};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONULL, MonitorFromWindow},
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
struct Display {
    monitor: isize,
    rect: Rect,
}

impl Display {
    fn measure(hwnd: isize) -> Option<Self> {
        let monitor = unsafe { MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONULL) };
        if monitor.is_null() { return None; }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 { return None; }
        let RECT { left: l, top: t, right: r, bottom: b } = info.rcMonitor;
        let rect = Rect { l, t, r, b };
        rect.size()?;
        Some(Self { monitor: monitor as isize, rect })
    }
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
    plan: Plan,
    tickets: [Option<Ticket>; 2],
    pending_teardown: Arc<AtomicBool>,
}

impl Show {
    fn retire(&self) {
        for ticket in self.tickets.iter().flatten() {
            ticket.retire();
        }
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
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct Face {
    pub(crate) live: Option<InkTone>,
    pub(crate) covered: Option<InkTone>,
    pub(crate) receipt: Option<PaletteCover>,
}

impl Glass {
    pub(crate) fn select(&mut self, next: Option<Plan>) {
        if self.plan == next {
            return;
        }
        self.stop();
        self.plan = next;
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
            && !self
                .current
                .as_ref()
                .is_some_and(|r| r.tickets.iter().flatten().any(Ticket::failed))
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
            if std::thread::Builder::new()
                .name("gpui-dock-material".into())
                .spawn(move || worker(rx))
                .is_err()
            {
                return self.decline(plan);
            }
            self.sender = Some(sender);
        }
        let show = Arc::new(Show {
            plan,
            tickets: plan.geometry.planes.map(|p| p.map(|_| Ticket::new(stamp))),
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
        std::array::from_fn(|i| {
            let Some(ticket) = self.current.as_ref().and_then(|r| r.tickets[i].as_ref()) else {
                return Face::default();
            };
            match ticket.frame() {
                InkFrame::Solid => Face::default(),
                InkFrame::Live(ink) => Face {
                    live: Some(ink),
                    ..Face::default()
                },
                InkFrame::Cover(ink, receipt) => Face {
                    live: None,
                    covered: Some(ink),
                    receipt: receipt.map(|token| PaletteCover::new(ticket.clone(), token)),
                },
            }
        })
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        self.stop();
    }
}

fn worker(commands: Receiver<Option<Work>>) {
    let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
    for work in commands.iter().flatten() {
        if !work.0.tickets[0].as_ref().is_some_and(Ticket::current) {
            continue;
        }
        let result = if initialized {
            run(&commands, &work.0)
        } else {
            Err("cannot initialize WinRT".into())
        };
        if let Err(error) = result {
            for ticket in work.0.tickets.iter().flatten() {
                ticket.fail();
            }
            if work.0.tickets[0].as_ref().is_some_and(Ticket::failed) {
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

fn run(commands: &Receiver<Option<Work>>, show: &Show) -> Result<(), String> {
    let plan = show.plan;
    let eligible = || show.tickets[0].as_ref().is_some_and(Ticket::current) && plan.valid();
    if !eligible() {
        return Err("owner or source changed before preparation".into());
    }
    let gpu = Gpu::acquire(HWND(plan.hwnd as _))?;
    let mut paint = paint::Composite::new(&gpu.device, &gpu.context, plan.geometry)?;
    let (w, h) = plan.geometry.size;
    if !eligible() {
        return Err("owner or source changed before binding".into());
    }
    let presenter = Presenter::bind(&gpu.device, HWND(plan.hwnd as _), w, h, false)?;
    if !GraphicsCaptureSession::IsSupported().map_err(|e| e.to_string())? {
        return Err("Windows display capture unsupported".into());
    }
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| e.to_string())?;
    let item: GraphicsCaptureItem = unsafe {
        interop.CreateForMonitor(HMONITOR(plan.display.monitor as _))
    }.map_err(|e| format!("Dock display source rejected: {e}"))?;
    let source = Capture::for_item(
        &gpu, item, plan.display.rect.size().ok_or("Dock display is empty")?, false, eligible,
    ).map_err(|e| format!("display capture could not start: {e}"))?;
    let mut timeout = after(WAIT);
    let pulse = tick(Duration::from_millis(40));
    let ticket = show.tickets[0].as_ref().ok_or("missing strip receipt")?;
    let mut accepted = 0;
    loop {
        crossbeam_channel::select_biased! {
            // Only a Stop can be sent while this lower tree owns its slot.
            // Do not consume a new Work here.
            recv(commands) -> _ => return Ok(()),
            recv(timeout) -> _ => return Err("no fresh display frame".into()),
            recv(source.closed) -> _ => return Err("display capture closed".into()),
            recv(pulse) -> _ => {
                if !eligible() { return Err("owner, display, consent or capture exclusion changed".into()) }
                if paint.vote(&show.tickets)? {
                    if !eligible() { return Err("source changed before ink handoff".into()) }
                    paint.present(&presenter)?;
                    unsafe { presenter.dcomp.WaitForCommitCompletion() }
                        .map_err(|e| format!("ink handoff commit: {e}"))?;
                    if !eligible() { return Err("source changed during ink handoff".into()) }
                    paint.finish_vote(&show.tickets);
                    native_dock::wake_if_open();
                }
            }
            recv(source.frames) -> ready => {
                ready.map_err(|_| "capture frame channel closed")?;
                if !eligible() { return Err("owner, display, consent or capture exclusion changed".into()); }
                let Some(frame) = source.acquire().map_err(|e| e.to_string())? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| e.to_string())?.Duration;
                if stamp <= accepted || !ticket.accepts(stamp) {
                    frame.Close().map_err(|e| e.to_string())?;
                    continue;
                }
                let texture = source.texture(&frame).map_err(|e| e.to_string())?;
                paint.draw(&texture)?;
                drop(texture);
                frame.Close().map_err(|e| e.to_string())?;
                if !eligible() { return Err("source changed during draw".into()) }
                paint.present(&presenter)?;
                if ticket.pending() {
                    unsafe { presenter.dcomp.WaitForCommitCompletion() }
                        .map_err(|e| format!("first optical frame commit: {e}"))?;
                    if !eligible() { return Err("source changed after commit".into()); }
                    paint.acknowledge(&show.tickets)?;
                    timeout = never();
                    native_dock::wake_if_open();
                    crate::logging::info(&format!(
                        "[gpui] Dock live Glass presented {w}x{h}px dpi={} picker={} source=display-backdrop cursor=off",
                        plan.geometry.dpi, plan.geometry.planes[1].is_some(),
                    ));
                }
                paint.note_frame(stamp, Instant::now());
                accepted = stamp;
            }
        }
    }
}
