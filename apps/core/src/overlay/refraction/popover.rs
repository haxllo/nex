//! One independently authorized source per visible dropdown. Window-only
//! permission never falls through to a display item.
//!
//! An ordinary live dropdown is one full-window sheet on the shared live Glass
//! engine at the AppBar’s 23-DIP corner radius. Control Center Home instead
//! publishes one independent rounded sheet per bento tile, so the outer panel
//! disappears and each tile is its own floating glass card over transparent
//! gaps. A Display capture keeps its lens padding inside the monitor's work
//! area, so the AppBar strip neither enters the crop nor vetoes the lens; a
//! Window capture refracts the previous foreground window. Each scope keeps
//! one persistent worker so the GPU device and shaders stay warm between
//! popup opens, like the Dock and Launcher.
use super::{
    external::{External, Rect, own_windows_excluded},
    glass_ps,
    launcher::{capture_excluded, source::Display},
    live::{Backdrop, Glass, MAX_SHEETS, Plan, Policy, Sheet},
};
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// Matches the dropdown window's own rounded contour (see `Menu::render`),
/// the AppBar’s 23-DIP radius.
const DROPDOWN_RADIUS_DIP: u16 = 23;
static WINDOW_CONSENT: AtomicBool = AtomicBool::new(false);
static DISPLAY_CONSENT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_display_consent(allowed: bool) {
    DISPLAY_CONSENT.store(allowed, Ordering::Release);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::overlay) enum Scope {
    Display,
    Window(isize),
}

fn scope(display: bool, window: bool, previous: Option<isize>) -> Option<Scope> {
    if display {
        Some(Scope::Display)
    } else if window {
        previous.map(Scope::Window)
    } else {
        None
    }
}

pub(in crate::overlay) fn selected(previous: Option<isize>) -> Option<Scope> {
    if !super::enabled() {
        return None;
    }
    scope(
        DISPLAY_CONSENT.load(Ordering::Acquire),
        WINDOW_CONSENT.load(Ordering::Acquire) || preview_override(),
        previous,
    )
}

impl Scope {
    fn allowed(self) -> bool {
        let previous = match self {
            Self::Window(hwnd) => Some(hwnd),
            Self::Display => None,
        };
        selected(previous) == Some(self)
    }
}

pub(crate) fn set_window_consent(allowed: bool) {
    WINDOW_CONSENT.store(allowed, Ordering::Release);
}

pub(in crate::overlay) fn enabled() -> bool {
    (DISPLAY_CONSENT.load(Ordering::Acquire)
        || WINDOW_CONSENT.load(Ordering::Acquire)
        || preview_override())
        && super::enabled()
}

pub(in crate::overlay) fn preview_override() -> bool {
    static PREVIEW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PREVIEW.get_or_init(|| {
        consent(std::env::var("NEX_GPUI_APPBAR_POPOVER_GLASS").ok().as_deref())
    })
}

fn consent(value: Option<&str>) -> bool {
    value == Some("allow-foreground-window-capture")
}

/// The active popup's identity for the shared worker. The policy reads this
/// instead of capturing one popup's state, so the worker and its D3D11 device
/// survive across popup windows.
struct Control {
    hwnd: isize,
    scope: Scope,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
    wake: async_channel::Sender<()>,
}

struct Shared {
    glass: Glass,
    control: Arc<Mutex<Option<Control>>>,
    generation: u64,
}

impl Shared {
    fn new(source: &'static str) -> Self {
        let control: Arc<Mutex<Option<Control>>> = Arc::new(Mutex::new(None));
        let valid_control = control.clone();
        let wake_control = control.clone();
        let glass = Glass::new(Policy {
            valid: Arc::new(move |plan: &Plan| {
                let guard = valid_control.lock().unwrap_or_else(|p| p.into_inner());
                let Some(c) = guard.as_ref() else { return false };
                c.hwnd == plan.hwnd
                    && c.scope.allowed()
                    && (c.current)()
                    && match c.scope {
                        Scope::Display => capture_excluded(plan.hwnd),
                        Scope::Window(_) => true,
                    }
            }),
            wake: Arc::new(move || {
                if let Some(c) = wake_control.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                    let _ = c.wake.try_send(());
                }
            }),
            role: "AppBar dropdown",
            source,
            second: None,
        });
        Self {
            glass,
            control,
            generation: 0,
        }
    }

    fn stop_if(&mut self, generation: u64) {
        if self.generation != generation {
            return;
        }
        self.glass.stop();
        *self.control.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

thread_local! {
    /// One warm worker per capture scope. Popups are sequential, so one
    /// worker each keeps the D3D11 device, shaders and pipeline warm without
    /// leaving capture running while no popup is open.
    static DISPLAY: RefCell<Shared> = RefCell::new(Shared::new("display-backdrop"));
    static WINDOW: RefCell<Shared> = RefCell::new(Shared::new("external-window"));
}

fn with_shared<R>(display: bool, f: impl FnOnce(&Shared) -> R, default: R) -> R {
    if display {
        DISPLAY.with(|s| f(&s.borrow()))
    } else {
        WINDOW.with(|s| f(&s.borrow()))
    }
}

/// One visible dropdown's lens handle over the persistent scope worker.
pub(in crate::overlay) struct Optic {
    generation: u64,
    display: bool,
    count: usize,
}

impl Optic {
    pub(in crate::overlay) fn start(
        owner: isize,
        scope: Scope,
        physical: (i32, i32, i32, i32),
        dpi: u32,
        tiles: Option<[Sheet; MAX_SHEETS]>,
        current: impl Fn() -> bool + Send + Sync + 'static,
        wake: async_channel::Sender<()>,
    ) -> Option<Self> {
        if !scope.allowed() || !current() {
            return None;
        }
        let current: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(current);
        let count = if tiles.is_some() { MAX_SHEETS } else { 1 };
        let plan = plan(owner, scope, physical, dpi, tiles)?;
        let display = scope == Scope::Display;
        // Retire any previous popup's lens on the other scope worker too.
        if display {
            WINDOW.with(|s| {
                let mut s = s.borrow_mut();
                let previous = s.generation;
                s.stop_if(previous);
            });
        } else {
            DISPLAY.with(|s| {
                let mut s = s.borrow_mut();
                let previous = s.generation;
                s.stop_if(previous);
            });
        }
        let cell = if display { &DISPLAY } else { &WINDOW };
        let generation = cell.with(|s| {
            let mut s = s.borrow_mut();
            s.generation = s.generation.wrapping_add(1);
            let generation = s.generation;
            *s.control.lock().unwrap_or_else(|p| p.into_inner()) = Some(Control {
                hwnd: owner,
                scope,
                current,
                wake,
            });
            s.glass.stop();
            s.glass.retry();
            s.glass.select(Some(plan));
            generation
        });
        Some(Self { generation, display, count })
    }

    /// Re-plan once per route. Reuse the live worker only for the same
    /// authorized popup. Glass::select handles a changed backdrop by retiring
    /// the old show. Never carry a crop over a failed permission check.
    pub(in crate::overlay) fn retarget(
        &mut self,
        owner: isize,
        physical: (i32, i32, i32, i32),
        dpi: u32,
        tiles: Option<[Sheet; MAX_SHEETS]>,
    ) -> bool {
        if !self.live() { return false; }
        let cell = if self.display { &DISPLAY } else { &WINDOW };
        let control = cell.with(|s| {
            let s = s.borrow();
            if s.generation != self.generation { return None; }
            let guard = s.control.lock().unwrap_or_else(|p| p.into_inner());
            let c = guard.as_ref().filter(|c| c.hwnd == owner)?;
            Some((c.scope, c.current.clone()))
        });
        let Some((scope, current)) = control else { return false };
        if !scope.allowed() || !current() { return false; }
        let Some(next) = plan(owner, scope, physical, dpi, tiles) else { return false };
        cell.with(|s| {
            let mut s = s.borrow_mut();
            if s.generation != self.generation { return false; }
            s.glass.select(Some(next));
            self.count = if tiles.is_some() { MAX_SHEETS } else { 1 };
            true
        })
    }

    pub(in crate::overlay) fn ink(&self) -> Option<glass_ps::InkTone> {
        self.ink_at(0)
    }

    /// All tiles must own a presented receipt before any Home ink appears.
    /// Local backdrop luminance can differ across the same captured display.
    pub(in crate::overlay) fn ink_at(&self, index: usize) -> Option<glass_ps::InkTone> {
        let (generation,count) = (self.generation,self.count);
        with_shared(self.display, |s| {
            if s.generation != generation || index >= count { return None; }
            let faces = s.glass.faces();
            if faces[..count].iter().any(|face| face.live.is_none()) { return None; }
            faces[index].live
        }, None)
    }

    pub(in crate::overlay) fn live(&self) -> bool {
        self.ink().is_some()
    }

    /// The lens was requested but has not produced a verified frame yet.
    pub(in crate::overlay) fn pending(&self) -> bool {
        let generation = self.generation;
        with_shared(
            self.display,
            |s| s.generation == generation && (s.glass.wants_lens() || s.glass.busy()),
            false,
        )
    }

    /// No lens is pending or live, so the dropdown falls back to clipped
    /// Acrylic (solid when Windows refuses it).
    pub(in crate::overlay) fn fallback(&self) -> bool {
        !self.pending()
    }

    pub(in crate::overlay) fn startable(&self) -> Option<Plan> {
        let generation = self.generation;
        with_shared(
            self.display,
            |s| (s.generation == generation).then(|| s.glass.startable()).flatten(),
            None,
        )
    }

    /// Returns whether the state changed so the caller repaints the fallback.
    pub(in crate::overlay) fn launch(&self, plan: Plan) -> bool {
        let generation = self.generation;
        if self.display {
            DISPLAY.with(|s| {
                let mut s = s.borrow_mut();
                s.generation == generation && s.glass.start(plan)
            })
        } else {
            WINDOW.with(|s| {
                let mut s = s.borrow_mut();
                s.generation == generation && s.glass.start(plan)
            })
        }
    }

    /// Stop this dropdown's lens (and capture) when the popup closes.
    pub(in crate::overlay) fn stop(&self) {
        let generation = self.generation;
        if self.display {
            DISPLAY.with(|s| s.borrow_mut().stop_if(generation));
        } else {
            WINDOW.with(|s| s.borrow_mut().stop_if(generation));
        }
    }
}

impl Drop for Optic {
    fn drop(&mut self) {
        self.stop();
    }
}

fn plan(
    owner: isize,
    scope: Scope,
    physical: (i32, i32, i32, i32),
    dpi: u32,
    tiles: Option<[Sheet; MAX_SHEETS]>,
) -> Option<Plan> {
    if !(96..=768).contains(&dpi) {
        return None;
    }
    let (x, y, w, h) = physical;
    let w = u32::try_from(w).ok().filter(|w| *w > 0)?;
    let h = u32::try_from(h).ok().filter(|h| *h > 0)?;
    let mut sheets = [None; MAX_SHEETS];
    if let Some(tiles) = tiles {
        for (slot, sheet) in sheets.iter_mut().zip(tiles) {
            *slot = Some(sheet);
        }
    } else {
        sheets[0] = Some(Sheet {
            x: 0,
            y: 0,
            w,
            h,
            radius_dip: DROPDOWN_RADIUS_DIP,
    shape: crate::overlay::dock_shape::SheetShape::Rounded,
        });
    }
    let (backdrop, within) = match scope {
        Scope::Display => {
            let display = Display::measure(owner)?;
            // The AppBar reserves space outside a maximized application's
            // visible frame. Keep the lens padding inside the work area so the
            // strip is never part of the crop and cannot veto the lens.
            let work = display.work()?;
            (Backdrop::Display(display), work)
        }
        Scope::Window(previous) => {
            let band = Rect {
                l: x,
                t: y,
                r: x.checked_add(i32::try_from(w).ok()?)?,
                b: y.checked_add(i32::try_from(h).ok()?)?,
            };
            let external = External::measure(previous, owner, &[band]).ok()?;
            let bounds = external.bounds;
            (Backdrop::Window(external), bounds)
        }
    };
    let measured = Plan::measure_within(
        owner, 0, (w, h), dpi, sheets, (x, y), backdrop, within,
    )?;
    if matches!(backdrop, Backdrop::Display(_))
        && !own_windows_excluded(&measured.areas(), Some(owner))
    {
        return None;
    }
    Some(measured)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropdown_sheet_uses_its_own_radius_and_keeps_padding_off_the_strip() {
        let sheet = |w: u32, h: u32, x: u32, y: u32| {
            Some(Sheet {
                x,
                y,
                w,
                h,
                radius_dip: DROPDOWN_RADIUS_DIP,
    shape: crate::overlay::dock_shape::SheetShape::Rounded,
            })
        };
        for dpi in [96, 120, 144] {
            let px = |dip: i32| (dip * dpi as i32 + 48) / 96;
            let strip_top = -71;
            let work_top = strip_top + px(30);
            let monitor = Rect {
                l: -1920,
                t: strip_top,
                r: 0,
                b: 760,
            };
            let work = Rect {
                l: monitor.l,
                t: work_top,
                r: monitor.r,
                b: monitor.b,
            };
            let band = (px(308) as u32, px(258) as u32);
            let placed = Plan::measure_within(
                7,
                0,
                band,
                dpi,
                [sheet(band.0, band.1, 0, 0), None],
                (-900, work_top + px(4)),
                Backdrop::Display(Display {
                    monitor: 11,
                    rect: monitor,
                }),
                work,
            )
            .expect("dropdown geometry inside the work area");
            let plane = placed.geometry.planes[0].expect("dropdown sheet");
            assert_eq!(plane.sheet.radius_dip, 23);
            let crop = plane.crop;
            assert_eq!(crop.panel, band);
            assert_eq!(crop.display, monitor.size().unwrap());
            // The sampled crop starts at the work-area edge, never in the strip.
            assert_eq!(crop.top, (work_top - strip_top) as u32);
            assert_eq!(crop.top + crop.pad, (work_top + px(4) - strip_top) as u32);
            assert_eq!(crop.pad, px(4) as u32);
            assert_eq!(crop.left, (-900 - monitor.l - px(4)) as u32);
            assert_eq!(crop.left + crop.pad, (-900 - monitor.l) as u32);
            // A band that reaches into the reserved strip is refused rather
            // than sampling or vetoing on the AppBar.
            assert!(
                Plan::measure_within(
                    7,
                    0,
                    band,
                    dpi,
                    [sheet(band.0, band.1, 0, 0), None],
                    (-900, work_top - 1),
                    Backdrop::Display(Display {
                        monitor: 11,
                        rect: monitor,
                    }),
                    work,
                )
                .is_none()
            );
        }
    }

    #[test]
    fn dropdown_scope_cannot_expand_without_explicit_display_permission() {
        assert_eq!(scope(false, false, Some(7)), None);
        assert_eq!(scope(false, true, None), None);
        assert_eq!(scope(false, true, Some(7)), Some(Scope::Window(7)));
        assert_eq!(scope(true, false, None), Some(Scope::Display));
        assert_eq!(scope(true, true, Some(7)), Some(Scope::Display));
    }

    #[test]
    fn launcher_monitor_consent_is_never_dropdown_consent() {
        for value in [
            None,
            Some("allow-monitor-capture"),
            Some("1"),
            Some("true"),
            Some(""),
        ] {
            assert!(!consent(value));
        }
        assert!(consent(Some("allow-foreground-window-capture")));
    }
}
