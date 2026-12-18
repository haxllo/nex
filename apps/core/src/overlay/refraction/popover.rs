//! One independently authorized source per visible dropdown. Window-only
//! permission never falls through to a display item.
use super::{
    BLUR_PAD, Gpu, HWND, Presenter,
    external::{External, Rect, own_windows_excluded},
    glass_ps,
    launcher::{source::{Capture as Source, Display}, capture_excluded, gate::Ticket, palette::Watch, liquid_look, geometry::Crop, material_target, now_qpc},
};
use crossbeam_channel::{Receiver, Sender, after, bounded, never, tick};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Graphics::Direct3D11::D3D11_BOX,
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

const STARTING: u8 = 0;
const LIVE: u8 = 1;
const COVER: u8 = 2;
const COVERED: u8 = 3;
const FALLBACK: u8 = 4;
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
    if !super::enabled() { return None; }
    scope(DISPLAY_CONSENT.load(Ordering::Acquire),
          WINDOW_CONSENT.load(Ordering::Acquire) || preview_override(), previous)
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
    (DISPLAY_CONSENT.load(Ordering::Acquire) || WINDOW_CONSENT.load(Ordering::Acquire) || preview_override()) && super::enabled()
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

pub(in crate::overlay) struct Optic {
    state: Arc<AtomicU8>,
    ticket: Ticket,
    _stop: Sender<()>,
}
impl Optic {
    pub(in crate::overlay) fn start(
        owner: isize,
        scope: Scope,
        physical: (i32, i32, i32, i32),
        dpi: u32,
        current: impl Fn() -> bool + Send + 'static,
        wake: async_channel::Sender<()>,
    ) -> Option<Self> {
        if !scope.allowed() || !current() {
            return None;
        }
        let (x, y, w, h) = physical;
        let sheet = Rect {
            l: x,
            t: y,
            r: x.checked_add(w)?,
            b: y.checked_add(h)?,
        };
        let state = Arc::new(AtomicU8::new(STARTING));
        let (tx, stop) = bounded::<()>(0);
        let flag = state.clone();
        let ticket = Ticket::new(0);
        let worker_ticket = ticket.clone();
        std::thread::Builder::new()
            .name("nex-popover-glass".into())
            .spawn(move || {
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                    // Drop the DComp tree, all source frames and WGC before asking
                    // for Desktop Acrylic on the same lower tree.
                    if let Err(reason) = session(
                        owner, scope, sheet, dpi, &worker_ticket, &current, &stop, &flag, &wake,
                    ) {
                        crate::logging::info(&format!(
                            "[gpui] AppBar dropdown optical fallback: {reason}"
                        ));
                    }
                    unsafe { RoUninitialize() };
                } else {
                    crate::logging::info("[gpui] AppBar dropdown optical fallback: WinRT initialization failed");
                }
                flag.store(FALLBACK, Ordering::Release);
                let _ = wake.try_send(());
            })
            .ok()?;
        Some(Self { state, ticket, _stop: tx })
    }
    pub(in crate::overlay) fn ink(&self) -> Option<glass_ps::InkTone> {
        if self.live() { self.ticket.ink() } else { None }
    }
    pub(in crate::overlay) fn live(&self) -> bool {
        self.state.load(Ordering::Acquire) == LIVE
    }
    pub(in crate::overlay) fn fallback(&self) -> bool {
        self.state.load(Ordering::Acquire) == FALLBACK
    }
    pub(in crate::overlay) fn covering(&self) -> bool {
        self.state.load(Ordering::Acquire) == COVER
    }
    pub(in crate::overlay) fn covered(&self) {
        let _ = self
            .state
            .compare_exchange(COVER, COVERED, Ordering::AcqRel, Ordering::Acquire);
    }
}

// The AppBar reserves space *outside* a maximized application's visible
// frame. Use the already-qualified app bounds, not the monitor origin; Crop
// shrinks its symmetric support if the popup is close to the work-area edge.
fn source_crop(sheet: Rect, source: Rect, dpi: u32, scope: Scope) -> Option<Crop> {
    let (w, h) = sheet.size()?;
    Crop::measure(
        (source.l, source.t, source.r, source.b),
        (
            sheet.l,
            sheet.t,
            i32::try_from(w).ok()?,
            i32::try_from(h).ok()?,
        ),
        match scope {
            // The strip itself must not enter a monitor crop or veto the lens.
            Scope::Display => 0,
            Scope::Window(_) => (u64::from(BLUR_PAD) * u64::from(dpi)).div_ceil(96) as u32,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn session(
    owner: isize,
    scope: Scope,
    sheet: Rect,
    dpi: u32,
    ticket: &Ticket,
    current: &impl Fn() -> bool,
    stop: &Receiver<()>,
    state: &AtomicU8,
    wake: &async_channel::Sender<()>,
) -> Result<(), String> {
    if !current() || !(96..=768).contains(&dpi) {
        return Err("ineligible placement".into());
    }
    enum Backdrop {
        Display(Display),
        Window(External),
    }
    let (backdrop, b) = match scope {
        Scope::Display => {
            let d = Display::measure(owner).ok_or("popup display unavailable")?;
            (Backdrop::Display(d), d.rect)
        }
        Scope::Window(prev) => {
            let e = External::measure(prev, owner, &[sheet])?;
            (Backdrop::Window(e), e.bounds)
        }
    };
    let crop = source_crop(sheet, b, dpi, scope).ok_or("partial source")?;
    let (w, h) = crop.panel;
    let (cw, ch) = crop.size();
    let sample = Rect {
        l: b.l + crop.left as i32,
        t: b.t + crop.top as i32,
        r: b.l + (crop.left + cw) as i32,
        b: b.t + (crop.top + ch) as i32,
    };
    let eligible = || scope.allowed() && current() && match backdrop {
        Backdrop::Display(d) => capture_excluded(owner) && Display::measure(owner) == Some(d)
            && own_windows_excluded(&[sample], None),
        Backdrop::Window(e) => e.is_current(owner, &[sample]),
    };
    if !current() {
        return Err("popup ownership changed before capture".into());
    }
    if let Backdrop::Window(ext) = backdrop { ext.check_current(owner, &[sample])?; }
    if !eligible() { return Err("popup source no longer eligible".into()); }
    let gpu = Gpu::acquire(HWND(owner as _))?;
    let shader = glass_ps::GlassPs::new(&gpu.device, &gpu.context)?;
    let surface_ink = shader.surface_ink(None)?;
    let mut watch = Watch::default();
    let look = liquid_look();
    let presenter = Presenter::bind(&gpu.device, HWND(owner as _), w, h, false)?;
    let mut last = now_qpc().ok_or("no compositor clock")?;
    let source = match backdrop {
        Backdrop::Display(d) => Source::for_display(&gpu, d.monitor, crop.display, eligible),
        Backdrop::Window(ext) => ext.capture(&gpu, eligible),
    }.map_err(|e| e.to_string())?;
    let region = D3D11_BOX {
        left: crop.left,
        top: crop.top,
        right: crop.left + cw,
        bottom: crop.top + ch,
        front: 0,
        back: 1,
    };
    let mut deadline = after(Duration::from_secs(2));
    // An unchanged source can stop producing frames. Still revoke on occlusion,
    // source move, dismissal, policy changes and Alt+Tab.
    let pulse = tick(Duration::from_millis(80));
    let result = (|| -> Result<(), String> {
        loop {
            crossbeam_channel::select_biased! {
                recv(stop) -> _ => break,
                recv(source.closed) -> _ => break,
                recv(deadline) -> _ => return Err("no fresh captured frame within two seconds".into()),
                recv(pulse) -> _ => {
                    if !eligible() { break; }
                    if watch.active() && watch.update_liquid(&shader, &surface_ink, ticket, Instant::now())? {
                        let _ = wake.try_send(());
                    }
                },
                recv(source.frames) -> msg => {
                    if msg.is_err() || !eligible() {break;}
                    let Some(frame)=source.acquire().map_err(|e|e.to_string())? else {continue};
                    let stamp=frame.SystemRelativeTime().map_err(|e|e.to_string())?.Duration;
                    if stamp<=last {frame.Close().map_err(|e|e.to_string())?;continue}
                    last=stamp;
                    let texture=source.texture(&frame).map_err(|e|e.to_string())?;
                    let target=material_target(&gpu,&presenter)?;
                    let draw=shader.draw_with_surface_ink(&texture,Some(&region),(cw,ch),(w,h),(w,h),0,crop.pad,12.,dpi as f32/96.,&look,&target,Some(&surface_ink));
                    shader.unbind();
                    draw?;
                    drop(texture); drop(target);
                    frame.Close().map_err(|e|e.to_string())?;
                    if !eligible() {break;}
                    presenter.present()?;
                    watch.note_frame(stamp, Instant::now());
                    if state.load(Ordering::Acquire)==STARTING {
                        unsafe {presenter.dcomp.WaitForCommitCompletion()}.map_err(|e|e.to_string())?;
                        if !eligible() {break;}
                        if !ticket.acknowledge(surface_ink.tone().ok_or("missing popup ink")?) { break; }
                        state.store(LIVE,Ordering::Release);
                        let _=wake.try_send(());
                        deadline=never();
                        crate::logging::info(match scope {
                            Scope::Display => "[gpui] AppBar dropdown: Liquid live, display, cursor off",
                            Scope::Window(_) => "[gpui] AppBar dropdown: Liquid live, external-window only, cursor off",
                        });
                    }
                }
            }
        }
        Ok(())
    })();
    // Stop the capture first. The last committed lower-tree surface can remain
    // while GPUI submits an opaque cover; no new source pixels are acquired.
    drop(source);
    if state.load(Ordering::Acquire) == LIVE && current() {
        state.store(COVER, Ordering::Release);
        let _ = wake.try_send(());
        for _ in 0..15 {
            if state.load(Ordering::Acquire) == COVERED {
                unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() };
                break;
            }
            if !current()
                || stop.recv_timeout(Duration::from_millis(16))
                    != Err(crossbeam_channel::RecvTimeoutError::Timeout)
            {
                break;
            }
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_popover_requires_a_committed_lens_before_removing_its_cover() {
        let (stop, _cancel) = bounded(0);
        let state = Arc::new(AtomicU8::new(STARTING));
        let optic = Optic {
            state: state.clone(),
            ticket: Ticket::new(0),
            _stop: stop,
        };
        assert!(!optic.live());
        assert!(!optic.fallback());
        optic.covered(); // An early paint callback must not advance the worker.
        assert_eq!(state.load(Ordering::Acquire), STARTING);

        state.store(LIVE, Ordering::Release);
        assert!(optic.live());
        optic.covered(); // A stale callback must not retire a committed lens.
        assert!(optic.live());

        state.store(COVER, Ordering::Release);
        assert!(optic.covering());
        assert!(!optic.live());
        assert!(!optic.fallback());
        optic.covered();
        assert_eq!(state.load(Ordering::Acquire), COVERED);
        assert!(!optic.live());
        assert!(!optic.fallback()); // Lower-tree release is not yet confirmed.

        state.store(FALLBACK, Ordering::Release);
        assert!(optic.fallback());
        assert!(!optic.live());
    }

    #[test]
    fn gpui_popover_crops_to_the_maximized_work_area_not_the_reserved_strip() {
        for dpi in [96, 120, 144] {
            let px = |dip| (dip * dpi as i32 + 48) / 96;
            let strip_top = -71;
            let work_top = strip_top + px(30);
            let source = Rect {
                l: -1920,
                t: work_top,
                r: 0,
                b: 760,
            };
            let sheet = Rect {
                l: -900,
                t: work_top + px(4),
                r: -900 + px(308),
                b: work_top + px(258),
            };
            let monitor = Rect { t: strip_top, ..source };
            let display = source_crop(sheet, monitor, dpi, Scope::Display).unwrap();
            assert_eq!(display.pad, 0);
            assert_eq!(display.size(), sheet.size().unwrap());
            assert_eq!(display.top, (sheet.t - strip_top) as u32);
            let crop = source_crop(sheet, source, dpi, Scope::Window(7)).unwrap();
            assert_eq!(crop.pad, px(4) as u32);
            assert_eq!(crop.top, 0);
            assert_eq!(crop.top + crop.pad, (sheet.t - work_top) as u32);
            assert_eq!(crop.left + crop.pad, (sheet.l - source.l) as u32);
            assert_eq!(crop.panel, sheet.size().unwrap());
            assert!(
                source_crop(
                    Rect {
                        t: work_top - 1,
                        ..sheet
                    },
                    source,
                    dpi,
                    Scope::Window(7),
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
