//! Shared live optical Glass surface.
//!
//! One nonactivating HWND whose lower DirectComposition tree carries up to
//! four sheets over a captured backdrop: the Dock (including its menu), the
//! Launcher panel, an AppBar dropdown or the Control Center bento tiles.
//! Display or window capture is
//! separately authorized in Settings. All frames stay on the local GPU; only
//! checked, padded sheet crops reach the lens shader.
//!
//! A live show owns one persistent worker. A geometry change is published in
//! place: the same capture and the same composition target re-clip a new crop
//! set from the retained backdrop frame, while the finished frame stays
//! registered to the same screen pixels with a temporary visual offset.
mod paint;
use super::{
    BLUR_PAD, Gpu, HWND, Presenter,
    external::{External, Rect, own_windows_excluded},
    glass_ps::InkTone,
    launcher::{
        self,
        gate::Ticket,
        geometry::Crop,
        source::{Capture, Display},
    },
};
use crossbeam_channel::{Receiver, Sender, after, bounded, never, tick};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::Graphics::{
    Direct3D11::{
        D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11Device,
        ID3D11Texture2D,
    },
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect},
};

const WAIT: Duration = Duration::from_secs(2);

/// Maximum sheets composited into one surface. The Dock uses one, while
/// Control Center Home uses one per bento tile.
pub(crate) const MAX_SHEETS: usize = 4;

/// One optical sheet inside the owner window, in physical pixels. `radius_dip`
/// is the sheet's visual corner radius (16 for the Dock and Launcher, 12 for
/// an AppBar dropdown) so the lower silhouette matches the window's own
/// rounded contour.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Sheet {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) radius_dip: u16,
    pub(crate) shape: crate::overlay::dock_shape::SheetShape,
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
pub(super) struct Plane {
    pub(super) sheet: Sheet,
    pub(super) crop: Crop,
}

/// Sheet geometry passed to the planner. Existing two-sheet callers keep
/// their `[Option<Sheet>; 2]` literals; multi-tile surfaces pass the full
/// `MAX_SHEETS` array.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Sheets(pub(crate) [Option<Sheet>; MAX_SHEETS]);

impl From<[Option<Sheet>; 2]> for Sheets {
    fn from(value: [Option<Sheet>; 2]) -> Self {
        let mut out = [None; MAX_SHEETS];
        out[0] = value[0];
        out[1] = value[1];
        Self(out)
    }
}

impl From<[Option<Sheet>; MAX_SHEETS]> for Sheets {
    fn from(value: [Option<Sheet>; MAX_SHEETS]) -> Self {
        Self(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Geometry {
    pub(super) size: (u32, u32),
    pub(super) dpi: u32,
    pub(super) planes: [Option<Plane>; MAX_SHEETS],
}

impl Geometry {
    /// `source` is the captured pixel space the crop coordinates address;
    /// `within` bounds the lens padding in the same space, so a dropdown can
    /// keep its blur halo off the AppBar strip while its crop still addresses
    /// the full monitor texture.
    fn measure(
        size: (u32, u32),
        dpi: u32,
        sheets: impl Into<Sheets>,
        origin: (i32, i32),
        source: Rect,
        within: Rect,
    ) -> Option<Self> {
        let sheets = sheets.into().0;
        let first = sheets[0]?;
        // A union uses a single optical plane; receipt 1 is reserved for
        // the menu's independent ink on that same plane.
        if sheets.iter().flatten().any(|s| s.shape.is_union())
            && (!first.shape.is_union() || sheets[1..].iter().any(Option::is_some))
        {
            return None;
        }
        if dpi == 0 || !first.inside(size) || !first.shape.valid(first.w, first.h) {
            return None;
        }
        let mut present = Vec::with_capacity(MAX_SHEETS);
        for sheet in sheets.iter().flatten() {
            if !sheet.inside(size) || !sheet.shape.valid(sheet.w, sheet.h) {
                return None;
            }
            // Independent sheets must stay strictly disjoint. A Dock + menu
            // silhouette is one union-shaped sheet, never two touching ones.
            if present.iter().any(|other: &Sheet| {
                let left = other.x.max(sheet.x);
                let top = other.y.max(sheet.y);
                let right = (other.x + other.w).min(sheet.x + sheet.w);
                let bottom = (other.y + other.h).min(sheet.y + sheet.h);
                left <= right && top <= bottom
            }) {
                return None;
            }
            present.push(*sheet);
        }
        let within = Rect {
            l: within.l.max(source.l),
            t: within.t.max(source.t),
            r: within.r.min(source.r),
            b: within.b.min(source.b),
        };
        if within.l >= within.r || within.t >= within.b {
            return None;
        }
        let wanted = u32::try_from((u64::from(BLUR_PAD) * u64::from(dpi)).div_ceil(96)).ok()?;
        let mut planes = [None; MAX_SHEETS];
        for (i, sheet) in sheets.into_iter().enumerate() {
            let Some(s) = sheet else { continue };
            let Rect { l: x, t: y, .. } = s.at(origin)?;
            let w = i32::try_from(s.w).ok()?;
            let h = i32::try_from(s.h).ok()?;
            // Refuse a sheet that leaves the capturable area: padding is clamped
            // inside `within`, never sampled from outside it.
            let pad = u32::try_from(x - within.l)
                .ok()?
                .min(u32::try_from(y - within.t).ok()?)
                .min(u32::try_from(within.r - x - w).ok()?)
                .min(u32::try_from(within.b - y - h).ok()?)
                .min(wanted);
            let crop = Crop::measure(
                (source.l, source.t, source.r, source.b),
                (x, y, w, h),
                pad,
            )?;
            planes[i] = Some(Plane { sheet: s, crop });
        }
        Some(Self { size, dpi, planes })
    }

    fn has_ink(&self, index: usize) -> bool {
        self.planes[index].is_some()
            || (index == 1 && self.planes[0].is_some_and(|p| p.sheet.shape.is_union()))
    }

    fn source_areas(self, source: Rect) -> Option<[Option<Rect>; MAX_SHEETS]> {
        let mut areas = [None; MAX_SHEETS];
        for (i, plane) in self.planes.into_iter().enumerate() {
            if let Some(Plane { crop, .. }) = plane {
                let (w, h) = crop.size();
                areas[i] = Some(
                    Sheet {
                        x: crop.left,
                        y: crop.top,
                        w,
                        h,
                        radius_dip: 0,
                        shape: crate::overlay::dock_shape::SheetShape::Rounded,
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
    let geometry = Geometry::measure(size, dpi, sheets, origin, source, source)?;
    let areas = geometry.source_areas(source)?;
    Some([0, 1].map(|i| areas[i].map(|r| (r.l, r.t, r.r, r.b))))
}

/// Public status categories contain no title, path or window identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Declined(pub(crate) &'static str);

impl Declined {
    pub(crate) const CONSENT_OFF: Self = Self("display capture not allowed in Settings");
    pub(crate) const PLACEMENT: Self = Self("waiting for matching placement");
    pub(crate) const fn new(reason: &'static str) -> Self {
        Self(reason)
    }
}

/// What the sheets refract. Both sources deliver frames in their own pixel
/// space, which is what the plan's crops address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Backdrop {
    Display(Display),
    Window(External),
}

impl Backdrop {
    fn rect(self) -> Rect {
        match self {
            Self::Display(d) => d.rect,
            Self::Window(w) => w.bounds,
        }
    }
    fn valid(self, hwnd: isize, areas: &[Rect]) -> bool {
        match self {
            Self::Display(d) => Display::measure(hwnd) == Some(d) && own_windows_excluded(areas, None),
            Self::Window(e) => e.is_current(hwnd, areas),
        }
    }
    fn capture(
        self, gpu: &Gpu, eligible: impl Fn() -> bool,
    ) -> Result<Capture, String> {
        match self {
            Self::Display(d) => {
                let size = d.rect.size().ok_or("glass display is empty")?;
                Capture::for_display(gpu, d.monitor, size, eligible)
                    .map_err(|e| format!("display capture could not start: {e}"))
            }
            Self::Window(e) => e
                .capture(gpu, eligible)
                .map_err(|e| format!("window capture could not start: {e}")),
        }
    }
}

/// One measured placement of a live surface. Identity (`hwnd`, `epoch`,
/// `backdrop`) decides whether a change reuses the running capture or retires
/// it; origin, size and the sheet crops may change in place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Plan {
    pub(crate) hwnd: isize,
    pub(crate) epoch: u32,
    pub(crate) origin: (i32, i32),
    pub(crate) geometry: Geometry,
    pub(super) backdrop: Backdrop,
    pub(super) areas: [Option<Rect>; MAX_SHEETS],
    /// Whole-surface opacity applied by the lens shader during directional
    /// reveal and reverse. Settled surfaces publish 1.0.
    pub(crate) fade: f32,
}

impl Plan {
    pub(super) fn measure(
        hwnd: isize,
        epoch: u32,
        size: (u32, u32),
        dpi: u32,
        sheets: impl Into<Sheets>,
        origin: (i32, i32),
        backdrop: Backdrop,
    ) -> Option<Self> {
        let source = backdrop.rect();
        Self::measure_within(hwnd, epoch, size, dpi, sheets, origin, backdrop, source)
    }

    /// Measure a plan whose lens padding must stay inside `within` (a sub-rect
    /// of the backdrop's pixel space in the same coordinates), e.g. the work
    /// area below the AppBar strip for a dropdown's display capture.
    pub(super) fn measure_within(
        hwnd: isize,
        epoch: u32,
        size: (u32, u32),
        dpi: u32,
        sheets: impl Into<Sheets>,
        origin: (i32, i32),
        backdrop: Backdrop,
        within: Rect,
    ) -> Option<Self> {
        let source = backdrop.rect();
        let geometry = Geometry::measure(size, dpi, sheets, origin, source, within)?;
        let areas = geometry.source_areas(source)?;
        Some(Self {
            hwnd,
            epoch,
            origin,
            geometry,
            backdrop,
            areas,
            fade: 1.0,
        })
    }

    /// A directional Launcher samples one bounded client crop. The visible
    /// quad moves inside that crop without resizing the GPU mip pyramid.
    /// Keep the full crop in areas so exclusion checks cover every read.
    pub(super) fn reveal_sheet(mut self, sheet: Sheet) -> Option<Self> {
        let size = self.geometry.size;
        let plane = self.geometry.planes[0].as_mut()?;
        if plane.crop.panel != size || !sheet.inside(size) {
            return None;
        }
        plane.sheet = sheet;
        Some(self)
    }

    pub(crate) fn with_fade(mut self, fade: f32) -> Self {
        self.fade = fade.clamp(0.0, 1.0);
        self
    }

    pub(super) fn areas(self) -> Vec<Rect> {
        self.areas.iter().flatten().copied().collect()
    }

    /// Same window, presentation generation and backdrop. Origin, size and
    /// sheet crops may move; the live capture and composition target survive
    /// that in place.
    fn same_surface(self, other: Self) -> bool {
        self.hwnd == other.hwnd && self.epoch == other.epoch && self.backdrop == other.backdrop
    }

    fn valid(self, policy: &Policy) -> bool {
        physical_client(self.hwnd, self.geometry.size, self.geometry.dpi) == Some(self.origin)
            && self.backdrop.valid(self.hwnd, &self.areas())
            && policy.allows(&self)
    }
}

pub(super) fn physical_client(hwnd: isize, size: (u32, u32), dpi: u32) -> Option<(i32, i32)> {
    let mut box_ = RECT::default();
    let mut origin = POINT { x: 0, y: 0 };
    (unsafe {
        GetDpiForWindow(hwnd as _) == dpi
            && GetClientRect(hwnd as _, &mut box_) != 0
            && ClientToScreen(hwnd as _, &mut origin) != 0
    } && (box_.right, box_.bottom) == (size.0 as i32, size.1 as i32))
        .then_some((origin.x, origin.y))
}

/// What a surface owns beyond the shared geometry: whether it may still show
/// (consent, ownership, capture exclusion, refusing overlays), where a receipt
/// change wakes the UI, and the names its status line uses.
#[derive(Clone)]
pub(crate) struct Policy {
    pub(super) valid: Arc<dyn Fn(&Plan) -> bool + Send + Sync>,
    pub(super) wake: Arc<dyn Fn() + Send + Sync>,
    pub(super) role: &'static str,
    pub(super) source: &'static str,
    /// Name of the second sheet in the status line, e.g. "picker".
    pub(super) second: Option<&'static str>,
}

impl Policy {
    fn allows(&self, plan: &Plan) -> bool {
        (*self.valid)(plan)
    }
    fn poke(&self) {
        (*self.wake)()
    }
}

struct Show {
    /// Latest plan the owner measured. The worker re-reads it on every frame,
    /// pulse and wake so a resize or picker change reuses the running capture
    /// instead of tearing the optical surface down and falling back to solid.
    plan: Mutex<Plan>,
    /// Monotonic plan revision, incremented under the plan lock on each
    /// `update`, and the revision already presented by the worker.
    revision: std::sync::atomic::AtomicU64,
    presented: std::sync::atomic::AtomicU64,
    repaint_on_present: AtomicBool,
    first: Ticket,
    rest: Mutex<[Option<Ticket>; MAX_SHEETS - 1]>,
    /// Poked when the owner publishes a new plan, so a re-clip is composed
    /// from the retained backdrop image instead of waiting for Windows to
    /// emit another captured frame (a static desktop emits none).
    wake: Sender<()>,
    policy: Policy,
    pending_teardown: Arc<AtomicBool>,
}

impl Show {
    fn plan(&self) -> Plan {
        *self.plan.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn tickets(&self) -> [Option<Ticket>; MAX_SHEETS] {
        let rest = self.rest.lock().unwrap_or_else(|p| p.into_inner());
        std::array::from_fn(|i| {
            if i == 0 {
                Some(self.first.clone())
            } else {
                rest[i - 1].clone()
            }
        })
    }
    fn fail(&self) {
        self.first.fail();
        let mut rest = self.rest.lock().unwrap_or_else(|p| p.into_inner());
        for ticket in rest.iter_mut().filter_map(Option::take) {
            ticket.fail();
        }
    }
    fn failed(&self) -> bool {
        self.first.failed()
            || self
                .rest
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .flatten()
                .any(Ticket::failed)
    }
    fn retire(&self) {
        self.first.retire();
        let mut rest = self.rest.lock().unwrap_or_else(|p| p.into_inner());
        for ticket in rest.iter_mut().filter_map(Option::take) {
            ticket.retire();
        }
    }
    fn mark_presented(&self, applied: &Plan) {
        let plan = self.plan.lock().unwrap_or_else(|p| p.into_inner());
        if *plan == *applied {
            let revision = self.revision.load(Ordering::Acquire);
            self.presented.store(revision, Ordering::Release);
            let wake = self.repaint_on_present.swap(false, Ordering::AcqRel);
            drop(plan);
            if wake {
                self.policy.poke();
            }
        }
    }

    // Serialize the check and subscription with mark_presented. A worker
    // that already finished needs no wake. A stale frame cannot consume it.
    fn defer_repaint(&self) -> bool {
        let _plan = self.plan.lock().unwrap_or_else(|p| p.into_inner());
        if self.presented.load(Ordering::Acquire) == self.revision.load(Ordering::Acquire) {
            return false;
        }
        self.repaint_on_present.store(true, Ordering::Release);
        true
    }

    /// Publish a new geometry for the same surface. Every new foreground
    /// region gets a receipt; an already-live first receipt stays live.
    fn update(&self, next: Plan) {
        let mut plan = self.plan.lock().unwrap_or_else(|p| p.into_inner());
        *plan = next;
        self.revision.fetch_add(1, Ordering::AcqRel);
        let mut rest = self.rest.lock().unwrap_or_else(|p| p.into_inner());
        let stamp = launcher::now_qpc();
        for i in 0..MAX_SHEETS - 1 {
            if !next.geometry.has_ink(i + 1) {
                if let Some(ticket) = rest[i].take() {
                    ticket.retire();
                }
            } else if rest[i].is_none()
                && let Some(stamp) = stamp
            {
                rest[i] = Some(Ticket::new(stamp));
            }
        }
        drop(rest);
        drop(plan);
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
        self.0.policy.poke();
    }
}

pub(crate) struct Glass {
    policy: Policy,
    plan: Option<Plan>,
    current: Option<Arc<Show>>,
    retiring: Option<Arc<AtomicBool>>,
    sender: Option<Sender<Option<Work>>>,
    wake: Option<Sender<()>>,
    unavailable: bool,
}

impl Glass {
    pub(crate) fn new(policy: Policy) -> Self {
        Self {
            policy,
            plan: None,
            current: None,
            retiring: None,
            sender: None,
            wake: None,
            unavailable: false,
        }
    }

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
            // worker re-clips its composite in place. The first receipt stays
            // live, so there is no fallback frame.
            show.update(plan);
        } else {
            // Still starting or waiting to retry on this geometry.
            self.unavailable = false;
        }
    }

    /// Keep a live optical show across a transient placement decline (the
    /// window is between resize frames). Only a policy/consent change retires it.
    pub(crate) fn select_result(&mut self, result: Result<Plan, Declined>) {
        match result {
            Ok(plan) => self.select(Some(plan)),
            Err(Declined(why)) if why == Declined::PLACEMENT.0 => {}
            Err(_) => self.select(None),
        }
    }

    pub(crate) fn stop(&mut self) {
        self.plan = None;
        self.unavailable = false;
        if let Some(show) = self.current.take() {
            show.retire();
            self.retiring = Some(show.pending_teardown.clone());
            if let Some(sender) = &self.sender {
                // Queue already has at most one Work; a retired Work may never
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

    /// Subscribe to the current plan without sleeping on the input thread.
    pub(crate) fn defer_repaint(&self) -> bool {
        self.current.as_ref().is_some_and(|show| !show.failed() && show.defer_repaint())
    }

    /// The last show failed (source, compositor or policy refused it).
    pub(crate) fn failed(&self) -> bool {
        self.current.as_ref().is_some_and(|r| r.failed())
    }

    /// The current plan was refused before it could start (placement, consent
    /// or exclusion not settled yet) and waits for the next publication.
    pub(crate) fn declined(&self) -> bool {
        self.unavailable && self.plan.is_some() && self.current.is_none()
    }

    pub(crate) fn startable(&self) -> Option<Plan> {
        if self.wants_lens() && self.current.is_none() && !self.busy() {
            self.plan
        } else {
            None
        }
    }

    /// Clear a declined start so the same geometry can be qualified again
    /// after a placement message (consent, exclusion or visibility may have
    /// changed without changing the geometry).
    pub(crate) fn retry(&mut self) {
        if self.current.is_none() && !self.busy() && !self.failed() {
            self.unavailable = false;
        }
    }

    /// Reject only the current start, never a successor or a live lens.
    /// The owner repaints so a lost next-frame qualification cannot leave
    /// the surface solid waiting for an unrelated foreground/model event.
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
        if !plan.valid(&self.policy) {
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
                .name("gpui-glass-material".into())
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
            revision: std::sync::atomic::AtomicU64::new(0),
            presented: std::sync::atomic::AtomicU64::new(u64::MAX),
            repaint_on_present: AtomicBool::new(false),
            first: Ticket::new(stamp),
            rest: Mutex::new(std::array::from_fn(|i| {
                plan.geometry.has_ink(i + 1).then(|| Ticket::new(stamp))
            })),
            wake: self.wake.clone().expect("wake sender exists with the worker"),
            policy: self.policy.clone(),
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

    pub(crate) fn faces(&self) -> [Face; MAX_SHEETS] {
        let Some(show) = self.current.as_ref() else {
            return std::array::from_fn(|_| Face::default());
        };
        let rest = show.rest.lock().unwrap_or_else(|p| p.into_inner());
        std::array::from_fn(|i| Face {
            live: if i == 0 {
                show.first.ink()
            } else {
                rest[i - 1].as_ref().and_then(Ticket::ink)
            },
        })
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Face {
    pub(crate) live: Option<InkTone>,
}

/// Reuse the surface's worker device across reveal cycles: capture and
/// presentation still stop on hide, but the D3D11 device (adapter selection
/// and driver init) stays warm, shortening the next reveal's first frame.
fn worker_gpu<'a>(cache: &'a mut Option<Gpu>, hwnd: isize) -> Result<&'a Gpu, String> {
    let handle = HWND(hwnd as _);
    let monitor = unsafe { MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST) };
    let wanted = super::monitor_adapter_luid(monitor);
    if cache.as_ref().is_none_or(|gpu| gpu.adapter_luid != wanted) {
        *cache = None;
        *cache = Some(Gpu::acquire(handle)?);
    }
    Ok(cache.as_ref().expect("glass device"))
}

fn worker(commands: Receiver<Option<Work>>, wake: Receiver<()>) {
    let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
    let mut cache: Option<Gpu> = None;
    for work in commands.iter().flatten() {
        if !work.0.first.current() {
            continue;
        }
        let result = if initialized {
            match worker_gpu(&mut cache, work.0.plan().hwnd) {
                Ok(gpu) => run(&commands, &wake, &work.0, gpu),
                Err(error) => Err(error),
            }
        } else {
            Err("cannot initialize WinRT".into())
        };
        if let Err(error) = result {
            // A device lost or removed during this show is reacquired fresh
            // for the next one.
            cache = None;
            work.0.fail();
            if work.0.first.failed() {
                crate::logging::warn(&format!(
                    "[gpui] {} optical surface unavailable: {error}; retaining fallback",
                    work.0.policy.role
                ));
            }
        }
    }
    if initialized {
        unsafe { RoUninitialize() };
    }
}

/// A GPU copy of the last accepted backdrop frame. Windows emits no new
/// capture frame while the backdrop is static (the hovering surface is excluded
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
        .map_err(|e| format!("glass retained texture: {e}"))?;
    out.ok_or_else(|| "missing retained backdrop texture".into())
}

/// Read the geometry the owner published. `None` when it matches what is
/// already presented or has not settled yet; an error when the surface
/// identity changed or a placement stayed invalid long enough to fail open.
/// Whether the surface may still show and its backdrop still matches: the
/// window is the one selected, consent is on, capture exclusion holds and no
/// uncapturable own window overlaps the sampled area.
fn surface_current(show: &Show) -> bool {
    let plan = show.plan();
    show.first.current()
        && show.policy.allows(&plan)
        && plan.backdrop.valid(plan.hwnd, &plan.areas())
}

fn geometry_change(
    show: &Show, applied: Plan, stale: &mut Option<Instant>,
) -> Result<Option<Plan>, String> {
    let desired = show.plan();
    if desired == applied {
        return Ok(None);
    }
    if !desired.same_surface(applied) {
        return Err("glass surface changed during presentation".into());
    }
    if !desired.valid(&show.policy) {
        let since = *stale.get_or_insert_with(Instant::now);
        if since.elapsed() > Duration::from_millis(600) {
            return Err("glass placement stayed stale".into());
        }
        return Ok(None);
    }
    *stale = None;
    Ok(Some(desired))
}

/// How long the lens shoulder width and optical corner radius glide from the
/// previous geometry's values to the new one after an in-place resize.
const MORPH: Duration = Duration::from_millis(160);

/// Curvature morph across a resize: the backdrop is already re-clipped to the
/// new geometry, and its bend parameters ease over a few frames from the old
/// sheet's values to the new ones instead of snapping.
struct Morph {
    started: Instant,
    from: [(f32, f32); MAX_SHEETS],
    to: [(f32, f32); MAX_SHEETS],
}

impl Morph {
    fn begin(
        from: [(f32, f32); MAX_SHEETS],
        to: [(f32, f32); MAX_SHEETS],
    ) -> Option<Self> {
        let changed =
            (0..MAX_SHEETS).any(|i| from[i] != to[i] && from[i].0 > 0.0 && to[i].0 > 0.0);
        changed.then(|| Self {
            started: Instant::now(),
            from,
            to,
        })
    }

    /// Redirect an in-flight morph to a newer geometry without restarting its
    /// clock. Per-frame geometry animation (a Launcher height tween feeding new
    /// plans) would otherwise restart the 160 ms tween on every frame and make
    /// the curvature lag behind the bounds until after the bounds settled.
    fn retarget(&mut self, to: [(f32, f32); MAX_SHEETS]) {
        self.to = to;
    }

    /// Interpolated parameters at `now` (ease-out cubic) and whether the
    /// morph has settled on its target. A sheet that appeared or vanished
    /// takes its target directly.
    fn sample(&self, now: Instant) -> ([(f32, f32); MAX_SHEETS], bool) {
        let raw = (now.duration_since(self.started).as_secs_f32() / MORPH.as_secs_f32()).min(1.0);
        let k = 1.0 - (1.0 - raw).powi(3);
        let mut out = self.to;
        for i in 0..MAX_SHEETS {
            if self.from[i].0 > 0.0 && self.to[i].0 > 0.0 {
                out[i] = (
                    self.from[i].0 + (self.to[i].0 - self.from[i].0) * k,
                    self.from[i].1 + (self.to[i].1 - self.from[i].1) * k,
                );
            }
        }
        (out, raw >= 1.0)
    }
}

/// Advance an active curvature morph on the composite and settle it on the
/// exact target parameters when the morph completes.
fn advance_morph(paint: &mut paint::Composite, morph: &mut Option<Morph>, now: Instant) {
    if let Some(m) = morph.as_ref() {
        let (params, done) = m.sample(now);
        paint.set_lens_parameters(params);
        if done {
            *morph = None;
        }
    }
}

/// Same capture, same composition target: only the crops and maybe the
/// swapchain size change, so the new frame replaces the old one without an
/// empty optical surface in between. While the replacement is composed the
/// finished frame stays registered to the screen (visual offset), so a window
/// resize never shows the old picture in the wrong place. Returns whether an
/// offset is held for `render` to clear.
fn retarget(
    presenter: &Presenter,
    paint: &mut paint::Composite,
    applied: &mut Plan,
    size: &mut (u32, u32),
    desired: Plan,
    morph: &mut Option<Morph>,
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
    // The directional owner already eases the contour on every frame.
    // A second curvature tween would trail it and redraw between owner ticks.
    if applied.fade < 1.0 || desired.fade < 1.0 {
        *morph = None;
        paint.retarget(desired.geometry, desired.fade)?;
        if (nw, nh) != *size {
            presenter.resize(nw, nh)?;
        }
        *size = (nw, nh);
        *applied = desired;
        return Ok(held);
    }
    let from = paint.current_lens_parameters();
    let to = paint::lens_parameters(desired.geometry);
    let continuing = if let Some(active) = morph.as_mut() {
        active.retarget(to);
        true
    } else {
        false
    };
    paint.retarget(desired.geometry, desired.fade)?;
    if (nw, nh) != *size {
        presenter.resize(nw, nh)?;
    }
    if continuing {
        if let Some(active) = morph.as_ref() {
            // Continue the existing glide from the currently sampled curvature.
            let (now_params, _) = active.sample(Instant::now());
            paint.set_lens_parameters(now_params);
        }
    } else {
        *morph = Morph::begin(from, to);
        if morph.is_some() {
            // Start the new geometry on the old curvature so it glides instead
            // of snapping; the shader's explicit overrides need a real sheet.
            let mut start = from;
            for i in 0..MAX_SHEETS {
                if start[i].0 <= 0.0 {
                    start[i] = to[i];
                }
            }
            paint.set_lens_parameters(start);
        }
    }
    *size = (nw, nh);
    *applied = desired;
    Ok(held)
}

/// Present the composed frame and acknowledge any receipt that was waiting
/// for it, or refresh the menu ink for changed bounds. Returns whether
/// a receipt was acknowledged or refreshed.
fn render(
    presenter: &Presenter,
    show: &Show,
    paint: &paint::Composite,
    applied: &Plan,
    size: (u32, u32),
    held: bool,
) -> Result<bool, String> {
    if !show.first.current() {
        return Err("source changed during draw".into());
    }
    let (matches, tickets) = {
        let latest = show.plan.lock().unwrap_or_else(|p| p.into_inner());
        (*latest == *applied, show.tickets())
    };
    let pending = tickets.iter().flatten().any(Ticket::pending);
    let vote_menu = tickets[1].is_some() && paint.menu_needs_ink();
    // Do not present/acknowledge a receipt for an intermediate plan
    // that the owner has already superseded. The next accepted image or
    // retained-image reclip can satisfy the current exact placement.
    if (pending || vote_menu) && (!matches || show.plan() != *applied || !applied.valid(&show.policy)) {
        return Ok(false);
    }
    if held || pending {
        presenter.offset(0., 0.)?;
    }
    paint.present(presenter)?;
    if !pending && !vote_menu {
        show.mark_presented(applied);
        return Ok(false);
    }
    unsafe { presenter.dcomp.WaitForCommitCompletion() }
        .map_err(|e| format!("first optical frame commit: {e}"))?;
    if !show.first.current() {
        return Err("source changed after commit".into());
    }
    if show.plan() != *applied || !applied.valid(&show.policy) {
        return Ok(false);
    }
    paint.acknowledge(&tickets)?;
    show.mark_presented(applied);
    let [first, second] = [
        tickets[0].as_ref().and_then(Ticket::ink),
        tickets[1].as_ref().and_then(Ticket::ink),
    ];
    crate::logging::info(&format!(
        "[gpui] {} live Glass ink={first:?} second={second:?}",
        show.policy.role,
    ));
    show.policy.poke();
    let (w, h) = size;
    let second = match show.policy.second {
        Some(name) => format!(" {name}={}", applied.geometry.has_ink(1)),
        None => String::new(),
    };
    crate::logging::info(&format!(
        "[gpui] {} live Glass presented {w}x{h}px dpi={}{second} source={} cursor=off",
        show.policy.role, applied.geometry.dpi, show.policy.source,
    ));
    Ok(true)
}

fn retained_frame_ready(ticket: &Ticket, accepted: i64) -> bool {
    accepted != 0 && ticket.accepts(accepted)
}

/// True when every pixel in the cropped region is pure black. WGC can hand
/// back such an empty placeholder frame right after a session starts (often
/// when the desktop is static); presenting it paints a black Glass sheet until
/// some later desktop change supplies a real frame.
fn crop_is_blank(data: &[u8], pitch: usize, w: u32, h: u32) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let row_bytes = (w as usize).saturating_mul(4);
    if pitch < row_bytes || data.len() < pitch.saturating_mul(h as usize) {
        return false;
    }
    for y in 0..h as usize {
        let row = &data[y * pitch..y * pitch + row_bytes];
        for px in row.chunks_exact(4) {
            if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                return false;
            }
        }
    }
    true
}

fn first_frame_blank(
    gpu: &Gpu,
    texture: &ID3D11Texture2D,
    geometry: Geometry,
) -> Result<bool, String> {
    let mut checked = false;
    for plane in geometry.planes.iter().flatten() {
        let crop = plane.crop;
        let (w, h) = crop.size();
        if w == 0 || h == 0 {
            continue;
        }
        checked = true;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut staging)) }
            .map_err(|e| format!("capture check texture: {e}"))?;
        let staging = staging.ok_or("capture check texture came back empty")?;
        let area = D3D11_BOX {
            left: crop.left,
            top: crop.top,
            right: crop.left + w,
            bottom: crop.top + h,
            front: 0,
            back: 1,
        };
        unsafe {
            gpu.context.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                texture,
                0,
                Some(std::ptr::from_ref(&area)),
            );
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("capture check map: {e}"))?;
            let pitch = mapped.RowPitch as usize;
            let bytes = (w as usize)
                .checked_mul(4)
                .and_then(|row| row.checked_mul(h as usize))
                .ok_or("capture check size overflow")?;
            let data = std::slice::from_raw_parts(mapped.pData as *const u8, bytes);
            let blank = crop_is_blank(data, pitch, w, h);
            gpu.context.Unmap(&staging, 0);
            if !blank {
                return Ok(false);
            }
        }
    }
    Ok(checked)
}

fn run(
    commands: &Receiver<Option<Work>>,
    wake: &Receiver<()>,
    show: &Show,
    gpu: &Gpu,
) -> Result<(), String> {
    let mut applied = show.plan();
    let eligible = || show.first.current() && show.plan().valid(&show.policy);
    if !eligible() {
        return Err("owner or source changed before preparation".into());
    }
    let backdrop = applied
        .backdrop
        .rect()
        .size()
        .ok_or("glass backdrop is empty")?;
    let retained = desktop_texture(&gpu.device, backdrop)?;
    let mut paint = paint::Composite::new(&gpu.device, &gpu.context, applied.geometry)?;
    paint.set_fade(applied.fade);
    let mut size = applied.geometry.size;
    if !(show.first.current() && show.plan().valid(&show.policy)) {
        return Err("owner or source changed before binding".into());
    }
    let presenter = Presenter::bind(&gpu.device, HWND(applied.hwnd as _), size.0, size.1, false)?;
    // 16 ms also paces the curvature morph after an in-place resize.
    let pulse = tick(Duration::from_millis(16));
    let mut accepted = 0;
    // A geometry the owner measured before its window settled can be stale by
    // the time its frame arrives. Skip those instead of tearing the optical
    // surface down; a placement that stays stale still fails open.
    let mut stale: Option<Instant> = None;
    let mut morph: Option<Morph> = None;
    // Compose a published geometry from the retained backdrop image, so a
    // picker opening or closing on a static desktop is re-clipped at once
    // instead of waiting for Windows to emit an unrelated frame.
    let reclip = |paint: &mut paint::Composite,
                  applied: &mut Plan,
                  size: &mut (u32, u32),
                  stale: &mut Option<Instant>,
                  morph: &mut Option<Morph>|
     -> Result<bool, String> {
        let Some(desired) = geometry_change(show, *applied, stale)? else { return Ok(false) };
        let held = retarget(&presenter, paint, applied, size, desired, morph)?;
        advance_morph(paint, morph, Instant::now());
        paint.draw(&retained)?;
        render(&presenter, show, paint, applied, *size, held)
    };
    let wake_ui: &(dyn Fn() + Send + Sync) = &*show.policy.wake;
    let mut capture_attempts = 0u8;
    'capture: loop {
        // Start display capture first: the pool and session are ready while the
        // crop pyramid and composition target are built, so the first captured
        // frame is not queued behind that preparation on every reveal.
        let source = applied
            .backdrop
            .capture(gpu, eligible)
            .map_err(|e| format!("capture could not start: {e}"))?;
        let mut timeout = after(WAIT);
        loop {
        crossbeam_channel::select_biased! {
            // Only a Stop can be sent while this lower tree owns its slot.
            // Do not consume a new Work here.
            recv(commands) -> _ => return Ok(()),
            recv(timeout) -> _ => return Err("no fresh backdrop frame".into()),
            recv(source.closed) -> _ => return Err("backdrop capture closed".into()),
            recv(pulse) -> _ => {
                if !surface_current(show) { return Err("owner, backdrop, consent or capture exclusion changed".into()) }
                // Before the first accepted WGC frame the retained texture
                // is uninitialized. Never draw or vote from it, even if a
                // placement wake arrives while capture is warming.
                if !retained_frame_ready(&show.first, accepted) { continue; }
                paint.vote(&show.tickets(), wake_ui)?;
                let reclipped = reclip(&mut paint, &mut applied, &mut size, &mut stale, &mut morph)?;
                if reclipped {
                    timeout = never();
                }
                // An accepted WGC frame may have been superseded while
                // its first commit was in flight. Recheck this exact plan,
                // even if the captured desktop stopped emitting frames.
                if !reclipped && (morph.is_some() || paint.menu_needs_ink()
                    || show.tickets().iter().flatten().any(Ticket::pending))
                {
                    advance_morph(&mut paint, &mut morph, Instant::now());
                    paint.draw(&retained)?;
                    if render(&presenter, show, &paint, &applied, size, false)? {
                        timeout = never();
                    }
                }
            }
            recv(wake) -> _ => {
                if !surface_current(show) { return Err("owner, backdrop, consent or capture exclusion changed".into()) }
                if retained_frame_ready(&show.first, accepted) && reclip(&mut paint, &mut applied, &mut size, &mut stale, &mut morph)? {
                    timeout = never();
                }
            }
            recv(source.frames) -> ready => {
                ready.map_err(|_| "capture frame channel closed")?;
                if !surface_current(show) { return Err("owner, backdrop, consent or capture exclusion changed".into()); }
                let Some(frame) = source.acquire().map_err(|e| e.to_string())? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| e.to_string())?.Duration;
                if stamp <= accepted || !show.first.accepts(stamp) {
                    frame.Close().map_err(|e| e.to_string())?;
                    continue;
                }
                let texture = source.texture(&frame).map_err(|e| e.to_string())?;
                if accepted == 0
                    && capture_attempts < 2
                    && first_frame_blank(gpu, &texture, applied.geometry)?
                {
                    let _ = frame.Close();
                    capture_attempts = capture_attempts.saturating_add(1);
                    crate::logging::info(&format!(
                        "[gpui] {} capture first frame blank; refreshing source attempt={capture_attempts}",
                        show.policy.role
                    ));
                    std::thread::sleep(Duration::from_millis(32));
                    continue 'capture;
                }
                unsafe {
                    gpu.context.CopySubresourceRegion(&retained, 0, 0, 0, 0, &texture, 0, None)
                };
                let staged = match geometry_change(show, applied, &mut stale) {
                    Ok(Some(desired)) => retarget(
                        &presenter,
                        &mut paint,
                        &mut applied,
                        &mut size,
                        desired,
                        &mut morph,
                    ),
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
                advance_morph(&mut paint, &mut morph, Instant::now());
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
}

#[cfg(test)]
mod in_place_tests {
    use super::*;

    fn plan(epoch: u32, with_picker: bool) -> Plan {
        let source = Rect { l: 0, t: 0, r: 1920, b: 1080 };
        let strip = Sheet { x: 20, y: 128, w: 200, h: 56, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
        let picker = with_picker.then_some(Sheet { x: 0, y: 0, w: 320, h: 120, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded });
        let origin = (200, 400);
        let display = Display { monitor: 7, rect: source };
        Plan::measure(
            11,
            epoch,
            (320, 184),
            96,
            [Some(strip), picker],
            origin,
            Backdrop::Display(display),
        )
        .expect("valid glass geometry")
    }

    #[test]
    fn blank_capture_check_ignores_only_fully_black_crops() {
        let w = 4u32;
        let h = 2u32;
        let black = vec![0u8; (w * h * 4) as usize];
        assert!(crop_is_blank(&black, (w * 4) as usize, w, h));
        let mut one = black.clone();
        one[(w + 2) as usize * 4 + 1] = 1;
        assert!(!crop_is_blank(&one, (w * 4) as usize, w, h));
        let mut opaque_black = black;
        for px in opaque_black.chunks_exact_mut(4) {
            px[3] = 255;
        }
        assert!(crop_is_blank(&opaque_black, (w * 4) as usize, w, h));
        assert!(!crop_is_blank(&[], 0, w, h));
    }

    #[test]
    fn a_resize_morphs_curvature_between_sheet_parameters_and_settles() {
        let mut from = [(0.0, 0.0); MAX_SHEETS];
        from[0] = (28.8, 28.8);
        from[1] = (0.0, 0.0);
        let mut to = [(0.0, 0.0); MAX_SHEETS];
        to[0] = (36.0, 36.0);
        to[1] = (30.0, 30.0);
        let morph = Morph::begin(from, to).expect("changed sheet parameters morph");
        let (start, done) = morph.sample(morph.started);
        assert!(!done);
        // An appearing second sheet takes its target immediately.
        assert_eq!(start[1], to[1]);
        assert!((start[0].0 - from[0].0).abs() < 0.01);
        let (end, done) = morph.sample(morph.started + MORPH + Duration::from_millis(1));
        assert!(done);
        assert_eq!(end, to);
        let (mid, _) = morph.sample(morph.started + MORPH / 2);
        assert!(mid[0].0 > from[0].0 && mid[0].0 < to[0].0);
        assert!(mid[0].1 > from[0].1 && mid[0].1 < to[0].1);
        assert!(Morph::begin(from, from).is_none());
    }

    #[test]
    fn an_in_flight_morph_redirects_without_restarting_its_clock() {
        let mut from = [(0.0, 0.0); MAX_SHEETS];
        from[0] = (20.0, 20.0);
        from[1] = (0.0, 0.0);
        let mut first = [(0.0, 0.0); MAX_SHEETS];
        first[0] = (30.0, 30.0);
        first[1] = (0.0, 0.0);
        let mut next = [(0.0, 0.0); MAX_SHEETS];
        next[0] = (36.0, 36.0);
        next[1] = (0.0, 0.0);
        let mut morph = Morph::begin(from, first).unwrap();
        let started = morph.started;
        morph.retarget(next);
        assert_eq!(morph.started, started);
        let (mid, done) = morph.sample(started + MORPH / 2);
        assert!(!done && mid[0].0 > from[0].0 && mid[0].0 < next[0].0);
        let (end, done) = morph.sample(started + MORPH + Duration::from_millis(1));
        assert!(done);
        assert_eq!(end, next);
    }

    #[test]
    fn a_retained_texture_cannot_open_the_first_receipt_without_a_fresh_accepted_frame() {
        let first = Ticket::new(100);
        assert!(!retained_frame_ready(&first, 0));
        assert!(!retained_frame_ready(&first, 99));
        assert!(!retained_frame_ready(&first, 100));
        assert!(retained_frame_ready(&first, 101));
        first.retire();
        assert!(!retained_frame_ready(&first, 101));
        let successor = Ticket::new(102);
        assert!(!retained_frame_ready(&successor, 101));
    }

    #[test]
    fn a_new_show_retires_old_failure_and_receipt_even_if_hide_was_coalesced() {
        let policy = Policy {
            valid: Arc::new(|_: &Plan| true),
            wake: Arc::new(|| {}),
            role: "Test",
            source: "display-backdrop",
            second: None,
        };
        let mut glass = Glass::new(policy.clone());
        let old = plan(10, false);
        let prior = Ticket::new(100);
        prior.fail();
        glass.plan = Some(old);
        glass.current = Some(Arc::new(Show {
            plan: Mutex::new(old),
            revision: std::sync::atomic::AtomicU64::new(0),
            presented: std::sync::atomic::AtomicU64::new(u64::MAX),
            repaint_on_present: AtomicBool::new(false),
            first: prior.clone(),
            rest: Mutex::new(std::array::from_fn(|_| None)),
            wake: bounded(1).0,
            policy,
            pending_teardown: Arc::new(AtomicBool::new(false)),
        }));
        assert!(glass.failed());
        let next = plan(11, false);
        glass.select(Some(next));
        assert!(!glass.failed());
        assert!(!prior.current());
        assert!(!prior.acknowledge(InkTone::Black));
        assert_eq!(glass.startable(), Some(next));
        assert!(glass.faces()[0].live.is_none());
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
            revision: std::sync::atomic::AtomicU64::new(0),
            presented: std::sync::atomic::AtomicU64::new(u64::MAX),
            repaint_on_present: AtomicBool::new(false),
            first: Ticket::new(0),
            rest: Mutex::new(std::array::from_fn(|_| None)),
            wake: bounded(1).0,
            policy: Policy {
                valid: Arc::new(|_: &Plan| true),
                wake: Arc::new(|| {}),
                role: "Test",
                source: "display-backdrop",
                second: Some("picker"),
            },
            pending_teardown: Arc::new(AtomicBool::new(false)),
        };
        show.mark_presented(&strip_only);
        assert!(!show.defer_repaint());
        show.update(plan(2, true));
        assert!(show.defer_repaint());
        show.mark_presented(&strip_only);
        assert!(show.repaint_on_present.load(Ordering::Acquire));
        show.mark_presented(&plan(2, true));
        assert!(!show.repaint_on_present.load(Ordering::Acquire));
        assert!(!show.defer_repaint());
        let picker = show.rest.lock().unwrap()[0]
            .clone()
            .expect("picker receipt");
        assert!(show.first.pending());
        assert!(picker.pending());
        assert!(show.first.current());
        show.update(strip_only);
        assert!(show.rest.lock().unwrap()[0].is_none());
        show.first.fail();
        assert!(show.failed());
    }
    #[test]
    fn gpui_dock_union_keeps_the_strip_live_and_retires_only_the_closed_menu() {
        use crate::overlay::dock_shape::SheetShape;

        let strip = plan(2, false);
        let union = Plan::measure(
            strip.hwnd, strip.epoch, strip.geometry.size, 96,
            [Some(Sheet {
                x: 20, y: 0, w: 200, h: 184, radius_dip: 16,
                shape: SheetShape::DockUnion { menu_w: 163, strip_w: 200, strip_h: 56, box_x: 0, box_y: 0, box_w: 0, box_h: 0 },
            }), None],
            strip.origin, strip.backdrop,
        ).unwrap();
        let mut glass = Glass::new(Policy {
            valid: Arc::new(|_: &Plan| true),
            wake: Arc::new(|| {}),
            role: "Test",
            source: "display-backdrop",
            second: Some("picker"),
        });
        let show = Arc::new(Show {
            plan: Mutex::new(strip),
            revision: std::sync::atomic::AtomicU64::new(0),
            presented: std::sync::atomic::AtomicU64::new(0),
            repaint_on_present: AtomicBool::new(false),
            first: Ticket::new(0),
            rest: Mutex::new(std::array::from_fn(|_| None)),
            wake: bounded(1).0,
            policy: glass.policy.clone(),
            pending_teardown: Arc::new(AtomicBool::new(false)),
        });
        glass.current = Some(show.clone());
        assert!(show.first.acknowledge(InkTone::White));
        show.update(union);
        let menu = show.tickets()[1].clone().unwrap();
        assert!(menu.pending());
        assert!(union.geometry.planes[1].is_none());
        assert!(menu.acknowledge(InkTone::Black));
        assert_eq!(glass.faces()[0].live, Some(InkTone::White));
        assert_eq!(glass.faces()[1].live, Some(InkTone::Black));

        show.update(strip);
        assert!(!menu.current());
        assert_eq!(glass.faces()[0].live, Some(InkTone::White));
        assert_eq!(glass.faces()[1].live, None);

        show.update(union);
        assert!(show.tickets()[1].as_ref().unwrap().pending());
    }

    #[test]
    fn touching_or_overlapping_sheets_still_reject_while_union_sheet_is_valid() {
        let source = Rect { l: 0, t: 0, r: 1920, b: 1080 };
        let display = Display { monitor: 7, rect: source };
        let strip = Sheet {
            x: 20, y: 128, w: 200, h: 56, radius_dip: 16,
            shape: crate::overlay::dock_shape::SheetShape::Rounded,
        };
        let touching = Sheet { x: 20, y: 72, w: 200, h: 56, ..strip };
        assert!(Plan::measure(
            11, 2, (320, 184), 96, [Some(strip), Some(touching)], (200, 400),
            Backdrop::Display(display),
        ).is_none());
        let overlapping = Sheet { x: 180, y: 100, w: 120, h: 80, ..strip };
        assert!(Plan::measure(
            11, 2, (320, 184), 96, [Some(strip), Some(overlapping)], (200, 400),
            Backdrop::Display(display),
        ).is_none());
        let union = Sheet {
            x: 0, y: 0, w: 209, h: 184, radius_dip: 16,
            shape: crate::overlay::dock_shape::SheetShape::DockUnion {
                menu_w: 163, strip_w: 209, strip_h: 56,
                box_x: 0, box_y: 0, box_w: 0, box_h: 0,
            },
        };
        let plan = Plan::measure(
            11, 2, (209, 184), 96, [Some(union), None], (200, 400),
            Backdrop::Display(display),
        ).expect("one union sheet is accepted");
        assert_eq!(plan.geometry.planes[0].unwrap().sheet, union);
    }

    #[test]
    fn transient_placement_decline_does_not_tear_down_the_live_glass_show() {
        let policy = Policy {
            valid: Arc::new(|_: &Plan| true),
            wake: Arc::new(|| {}),
            role: "Test",
            source: "display-backdrop",
            second: Some("picker"),
        };
        let strip = plan(2, false);
        let combined = plan(2, true);
        let mut glass = Glass::new(policy.clone());
        glass.plan = Some(strip);
        glass.current = Some(Arc::new(Show {
            plan: Mutex::new(strip),
            revision: std::sync::atomic::AtomicU64::new(0),
            presented: std::sync::atomic::AtomicU64::new(u64::MAX),
            repaint_on_present: AtomicBool::new(false),
            first: Ticket::new(100),
            rest: Mutex::new(std::array::from_fn(|_| None)),
            wake: bounded(1).0,
            policy,
            pending_teardown: Arc::new(AtomicBool::new(false)),
        }));
        glass.select_result(Err(Declined::PLACEMENT));
        assert!(glass.current.is_some());
        assert_eq!(glass.plan, Some(strip));
        glass.select_result(Ok(combined));
        assert!(glass.current.is_some());
        assert_eq!(glass.plan, Some(combined));
        glass.select_result(Err(Declined::CONSENT_OFF));
        assert!(glass.current.is_none());
        assert_eq!(glass.plan, None);
    }

}
