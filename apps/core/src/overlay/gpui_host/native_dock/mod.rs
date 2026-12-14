//! Native running-app strip on the shared desktop GPUI loop.
//! Preparation is invisible. Only the Tao coordinator can reveal a painted
//! presentation. The runtime owns Explorer and its independent recovery route.
mod coating;
mod hwnd;
mod model;
pub(crate) use model::current_turn;
mod view;

use super::{SharedState, ThemeMode};
use crate::config::PanelBackground;
use crate::dock_snapshot::{DockAction, DockSnapshot, DockTarget};
use crate::overlay::host::UiCommand;
use crate::overlay::refraction::launcher::dock as optics;
use crate::overlay::shell_surface::recovery::{Access, Challenge, Guard};
use std::time::Instant;
use gpui::{
    App, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, prelude::*, px, size,
};
use raw_window_handle::HasWindowHandle;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering},
};
use tao::event_loop::EventLoopProxy;
type Proxy = EventLoopProxy<UiCommand>;
pub(crate) enum Event {
    Painted(FrameReceipt),
    Failed(u32),
    Fallback(u32),
    Action(u32, DockTarget, DockAction),
    Library(u32),
}
pub(crate) struct FrameReceipt {
    pub(super) viewport: (i32, i32),
    pub(crate) epoch: u32,
    pub(super) snapshot: Arc<DockSnapshot>,
    foreground_revision: u64,
    style_revision: u64,
}
impl FrameReceipt {
    pub(crate) fn matches(&self, current: &Arc<DockSnapshot>) -> bool {
        let current_style = {
            let f = bridge().value.lock().unwrap_or_else(|p| p.into_inner());
            self.foreground_revision == f.foreground_revision
                && self.style_revision == f.style_revision
        };
        current_style
            && Arc::ptr_eq(&self.snapshot, current)
            && hwnd::matches_view(
                HWND_NATIVE.load(Ordering::Acquire),
                self.viewport.0,
                self.viewport.1,
            )
    }
}
static PLACED: AtomicU32 = AtomicU32::new(0);
static GRANTED: AtomicU32 = AtomicU32::new(0);
static DESIRED: AtomicU32 = AtomicU32::new(0);
static FAILED: AtomicBool = AtomicBool::new(false);
static HWND_NATIVE: AtomicIsize = AtomicIsize::new(0);
static NEXT_PICKER: AtomicU64 = AtomicU64::new(1);
static OPEN_PICKER: AtomicU64 = AtomicU64::new(0);
static DISMISSED_PICKER: AtomicU64 = AtomicU64::new(0);

fn new_picker() -> u64 {
    let id = NEXT_PICKER.fetch_add(1, Ordering::Relaxed);
    OPEN_PICKER.store(id, Ordering::Release);
    id
}

fn forget_picker(id: u64) {
    let _ = OPEN_PICKER.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
}

pub(crate) fn picker_open() -> bool {
    OPEN_PICKER.load(Ordering::Acquire) != 0
}

/// Reuse the launcher mouse-down observation without consuming or replaying it.
pub(crate) fn observe_pointer_down(point: windows_sys::Win32::Foundation::POINT) {
    let id = OPEN_PICKER.load(Ordering::Acquire);
    if id != 0
        && let Some(raw) = visible_hwnd()
        && hwnd::screen_click_outside(raw, point)
        && DISMISSED_PICKER.fetch_max(id, Ordering::AcqRel) < id
    {
        wake_if_open();
    }
}

pub(crate) fn observe_pointer_down_at_cursor() {
    if picker_open() {
        let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) } != 0 {
            observe_pointer_down(point);
        }
    }
}
#[derive(Clone, Default)]
struct Frame {
    epoch: u32,
    anchor: isize,
    mode: Option<ThemeMode>,
    background: Option<PanelBackground>,
    style_revision: u64,
    snapshot: Option<Arc<DockSnapshot>>,
    foreground: Option<model::WindowOwner>,
    // A→B→A can coalesce into one wake; do not let an old receipt
    // suppress the new acknowledgment when the identity comes back.
    foreground_revision: u64,
    deadline: Option<std::time::Instant>,
}
impl Frame {
    // A Black -> dark Acrylic transition doesn't change ThemeMode. A
    // coalesced A -> B -> A must also retire the old first-frame receipt.
    fn set_style(&mut self, mode: ThemeMode, background: PanelBackground) -> bool {
        if self.mode == Some(mode) && self.background == Some(background) {
            return false;
        }
        self.mode = Some(mode);
        self.background = Some(background);
        self.style_revision = self.style_revision.wrapping_add(1);
        true
    }
}

struct Bridge {
    value: Mutex<Frame>,
    tx: async_channel::Sender<()>,
    rx: async_channel::Receiver<()>,
}
fn bridge() -> &'static Bridge {
    static BUS: OnceLock<Bridge> = OnceLock::new();
    BUS.get_or_init(|| {
        let (tx, rx) = async_channel::bounded(1);
        Bridge {
            value: Mutex::default(),
            tx,
            rx,
        }
    })
}
static REPLACEMENT: OnceLock<bool> = OnceLock::new();

// Comparison is opaque-only. Capture is a separate explicit permission:
// neither the launcher grant nor merely selecting Glass authorizes it.
fn supported_with_permission(background: PanelBackground, replacement: bool, dock_glass: bool) -> bool {
    background.is_opaque()
        || (replacement && (background == PanelBackground::Acrylic
            || background == PanelBackground::Glass && dock_glass))
}

fn supported(background: PanelBackground, replacement: bool) -> bool {
    supported_with_permission(background, replacement, optics::opted_in())
}

pub(crate) fn select_startup_material(background: PanelBackground) {
    REPLACEMENT.get_or_init(|| {
        model::replacement_at_startup(
            supported(background, true),
            std::env::var("NEX_GPUI_NATIVE_DOCK_REPLACE").ok().as_deref(),
            std::env::var("NEX_APPBAR_DOCK_PREVIEW").ok().as_deref(),
            super::comparing() && !super::requested_only(),
        )
    });
}

pub(crate) fn replacement_requested() -> bool {
    REPLACEMENT.get().copied().unwrap_or(false)
}

/// AppBar may start its loop before Tao has an event proxy. This bounded
/// registration works in either order, without a second GPUI application.
fn coordinator() -> &'static (async_channel::Sender<Proxy>, async_channel::Receiver<Proxy>) {
    static PIPE: OnceLock<(async_channel::Sender<Proxy>, async_channel::Receiver<Proxy>)> = OnceLock::new();
    PIPE.get_or_init(|| async_channel::bounded(1))
}

pub(crate) fn register_desktop_coordinator(proxy: Proxy) {
    if replacement_requested() && !super::launcher_loop_requested() {
        let _ = coordinator().0.try_send(proxy);
    }
}

pub(crate) fn install_on_desktop_loop(cx: &mut App) {
    if !replacement_requested() {
        return;
    }
    let rx = coordinator().1.clone();
    cx.spawn(async move |cx| {
        if let Ok(proxy) = rx.recv().await {
            rx.close();
            let _ = cx.update(|cx| start(cx, proxy));
        }
    })
    .detach();
}

#[derive(Default)]
struct LeaseProbe {
    guard: Guard,
    pending: Mutex<Option<Challenge>>,
    presented: Mutex<Option<hwnd::DisplayStamp>>,
}

fn lease_probe() -> &'static LeaseProbe {
    static PROBE: OnceLock<LeaseProbe> = OnceLock::new();
    PROBE.get_or_init(LeaseProbe::default)
}

pub(crate) fn reset_replacement() {
    let probe = lease_probe();
    let mut pending = probe.pending.lock().unwrap_or_else(|p| p.into_inner());
    probe.guard.challenge(false, Instant::now());
    *pending = None;
    *probe.presented.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

pub(crate) fn replacement_health(state: &SharedState, now: Instant) -> Access {
    if !replacement_requested() || !candidate(state) {
        return Access::Lost;
    }
    let probe = lease_probe();
    // Losing the verified window, its display, or its DPI must fail open,
    // even while the strip is parked and cannot report visible frames.
    {
        let Ok(stamp) = probe.presented.lock() else { return Access::Lost };
        if stamp.is_some() && *stamp != hwnd::display_stamp(HWND_NATIVE.load(Ordering::Acquire)) {
            return Access::Lost;
        }
    }
    if let Ok(mut pending) = probe.pending.lock()
        && let Some(challenge) = probe.guard.challenge(true, now)
    {
        *pending = Some(challenge);
        let _ = bridge().tx.try_send(());
    }
    probe.guard.access(now)
}

pub(crate) fn replacement_painted() -> bool {
    can_dispatch(DESIRED.load(Ordering::Acquire))
        && lease_probe().presented.lock().is_ok_and(|stamp| stamp.is_some())
}

/// Consumed on the GPUI owner, never by the coordinator or worker.
fn answer_replacement_probe() {
    let probe = lease_probe();
    let challenge = probe.pending.lock().ok().and_then(|mut p| p.take());
    if let Some(challenge) = challenge {
        probe.guard.answer(challenge, Access::Ready);
    }
}

pub(crate) fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    replacement_requested() || *ON.get_or_init(|| {
        model::opt_in(
            super::requested_only(),
            std::env::var("NEX_GPUI_NATIVE_DOCK").ok().as_deref(),
            std::env::var("NEX_APPBAR_DOCK_PREVIEW").ok().as_deref(),
        )
    })
}
pub(crate) fn candidate(state: &SharedState) -> bool {
    requested()
        && (super::only_mode()
            || (replacement_requested() && !super::launcher_loop_requested()))
        && !FAILED.load(Ordering::Acquire)
        && state.lock().is_ok_and(|s| supported(s.panel_background, replacement_requested()))
}
pub(crate) fn begin(state: &SharedState, anchor: isize, epoch: u32) -> bool {
    if !candidate(state) {
        cancel();
        return false;
    }
    let Ok(s) = state.lock() else { return false };
    if !supported(s.panel_background, replacement_requested()) {
        return false;
    }
    cancel();
    let mut f = bridge().value.lock().unwrap_or_else(|p| p.into_inner());
    f.anchor = anchor;
    f.foreground = hwnd::foreground();
    f.epoch = epoch;
    f.deadline = std::time::Instant::now().checked_add(std::time::Duration::from_millis(1500));
    f.set_style(
        ThemeMode::for_panel(s.panel_background, s.theme, None),
        s.panel_background,
    );
    DESIRED.store(epoch, Ordering::Release);
    drop(f);
    wake_if_open();
    true
}
pub(crate) fn refresh(state: &SharedState) {
    if !active() {
        return;
    }
    if let Ok(s) = state.lock() {
        let mut f = bridge().value.lock().unwrap_or_else(|p| p.into_inner());
        if !f.set_style(
            ThemeMode::for_panel(s.panel_background, s.theme, None),
            s.panel_background,
        ) {
            return;
        }
    }
    wake_if_open()
}
pub(crate) fn groups(snapshot: &Arc<DockSnapshot>) {
    if !requested() || FAILED.load(Ordering::Acquire) {
        return;
    }
    bridge()
        .value
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .snapshot = Some(snapshot.clone());
    wake_if_open()
}
/// Reuse the existing owner tick. No work while the native dock is parked,
/// and no repaint for an unchanged observation.
pub(crate) fn refresh_foreground() {
    let epoch = DESIRED.load(Ordering::Acquire);
    if epoch == 0 {
        return;
    }
    let foreground = hwnd::foreground();
    let mut frame = bridge().value.lock().unwrap_or_else(|p| p.into_inner());
    if frame.epoch != epoch || frame.foreground == foreground {
        return;
    }
    frame.foreground = foreground;
    frame.foreground_revision = frame.foreground_revision.wrapping_add(1);
    drop(frame);
    wake_if_open();
}

pub(crate) fn active() -> bool {
    DESIRED.load(Ordering::Acquire) != 0
}
pub(crate) fn granted(epoch: u32) -> bool {
    epoch != 0 && GRANTED.load(Ordering::Acquire) == epoch
}
pub(crate) fn owns(epoch: u32) -> bool {
    epoch != 0 && DESIRED.load(Ordering::Acquire) == epoch
}
pub(crate) fn visible_hwnd() -> Option<isize> {
    (GRANTED.load(Ordering::Acquire) != 0)
        .then(|| HWND_NATIVE.load(Ordering::Acquire))
        .filter(|r| *r != 0)
}
pub(crate) fn owns_window(raw: isize) -> bool {
    raw != 0 && HWND_NATIVE.load(Ordering::Acquire) == raw
}

pub(crate) fn picker_revision() -> u64 {
    NEXT_PICKER.load(Ordering::Acquire)
}

pub(crate) fn glass_owner(epoch: u32, style: u64) -> bool {
    replacement_requested()
        && can_dispatch(epoch)
        && bridge().value.lock().is_ok_and(|f| {
            f.epoch == epoch
                && f.style_revision == style
                && f.background == Some(PanelBackground::Glass)
        })
}

pub(crate) use hwnd::glass_geometry;

pub(crate) fn reveal(epoch: u32) -> bool {
    let raw = HWND_NATIVE.load(Ordering::Acquire);
    if !owns(epoch) || PLACED.load(Ordering::Acquire) != epoch || !hwnd::revealable(raw) {
        return false;
    }
    if hwnd::cloak(raw, false) && crate::overlay::probe::cloaked(raw as _) == 0 {
        if replacement_requested() {
            let Some(stamp) = hwnd::display_stamp(raw) else {
                GRANTED.store(0, Ordering::Release);
                hwnd::conceal(raw);
                return false;
            };
            *lease_probe().presented.lock().unwrap_or_else(|p| p.into_inner()) = Some(stamp);
        }
        GRANTED.store(epoch, Ordering::Release);
        // Capture is not even eligible until the solid strip is visible.
        if optics::opted_in() {
            wake_if_open();
        }
        true
    } else {
        GRANTED.store(0, Ordering::Release);
        hwnd::conceal(raw);
        false
    }
}
pub(crate) fn can_dispatch(epoch: u32) -> bool {
    granted(epoch)
        && owns(epoch)
        && visible_hwnd().is_some_and(|raw| {
            hwnd::revealable(raw) && crate::overlay::probe::cloaked(raw as _) == 0
        })
}
/// Reuse Tao's existing 50ms liveness tick; rapid hide/show does not spawn
/// timers. No lock or clock read once granted or while inactive.
pub(crate) fn expired() -> Option<u32> {
    let epoch = DESIRED.load(Ordering::Acquire);
    if epoch == 0 || granted(epoch) {
        return None;
    }
    let f = bridge().value.lock().ok()?;
    (f.epoch == epoch && f.deadline.is_some_and(|t| std::time::Instant::now() >= t))
        .then_some(epoch)
}
pub(crate) fn cancel() {
    OPEN_PICKER.store(0, Ordering::Release);
    let previous = DESIRED.swap(0, Ordering::AcqRel);
    PLACED.store(0, Ordering::Release);
    GRANTED.store(0, Ordering::Release);
    hwnd::conceal(HWND_NATIVE.load(Ordering::Acquire));
    if previous != 0 {
        let _ = bridge().tx.try_send(());
    }
}
pub(crate) fn disable() {
    FAILED.store(true, Ordering::Release);
    cancel();
    if requested() {
        let bus = bridge();
        *bus.value.lock().unwrap_or_else(|p| p.into_inner()) = Frame::default();
        bus.tx.close();
    }
}
pub(crate) fn wake_if_open() {
    if active() {
        let _ = bridge().tx.try_send(());
    }
}
fn send(proxy: &Proxy, event: Event) {
    let _ = proxy.send_event(UiCommand::NativeDock(event));
}
fn create(
    cx: &mut App,
    proxy: &Proxy,
) -> Option<(WindowHandle<view::Dock>, isize)> {
    let bounds = Bounds::centered(None, size(px(model::strip_width(0)), px(model::STRIP)), cx);
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: WindowKind::PopUp,
                show: false,
                focus: false,
                is_resizable: false,
                is_minimizable: false,
                is_movable: false,
                titlebar: Some(TitlebarOptions {
                    title: Some("Nex Dock".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |_, cx| cx.new(|_| view::Dock::new(proxy.clone())),
        )
        .ok()?;
    let raw = handle
        .update(cx, |_, w, _| match w.window_handle().ok()?.as_raw() {
            raw_window_handle::RawWindowHandle::Win32(win) => Some(win.hwnd.get()),
            _ => None,
        })
        .ok()
        .flatten()
        .unwrap_or(0);
    let mut own = Some(handle.into());
    let proxy = proxy.clone();
    cx.on_window_closed(move |cx| {
        if super::visibility::take_closed_owner(&mut own, &cx.windows()) {
            let epoch = DESIRED.load(Ordering::Acquire);
            if epoch != 0 {
                send(&proxy, Event::Failed(epoch))
            }
        }
    })
    .detach();
    Some((handle, raw))
}
pub(super) fn start(cx: &mut App, proxy: Proxy) {
    if !requested() {
        return;
    }
    let rx = bridge().rx.clone();
    cx.spawn(async move |cx| {
        let mut window: Option<WindowHandle<view::Dock>> = None;
        let mut hover_epoch = 0;
        let mut surface = coating::Surface::default();
        let mut glass = optics::Surface::default();
        while rx.recv().await.is_ok() {
            if replacement_requested() {
                answer_replacement_probe();
            }
            let frame = bridge()
                .value
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let epoch = frame.epoch;
            let anchor = frame.anchor;
            if super::visibility::dock_hover_boundary(&mut hover_epoch, DESIRED.load(Ordering::Acquire))
                && let Some(handle) = window
            {
                super::reset_hover(handle.into(), cx);
            }
            if !owns(epoch) {
                glass.stop();
                if !active() {
                    hwnd::park(HWND_NATIVE.load(Ordering::Acquire));
                }
                continue;
            }
            if window.is_none() {
                let created = cx.update(|cx| create(cx, &proxy)).ok().flatten();
                let Some((handle, raw)) = created else {
                    send(&proxy, Event::Failed(epoch));
                    continue;
                };
                // SetWindowPos/WM_DPICHANGED/WM_SIZE can synchronously enter
                // GPUI. Neither an App nor a Window/Entity may be borrowed.
                if !hwnd::configure(raw) {
                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                    send(&proxy, Event::Failed(epoch));
                    continue;
                }
                HWND_NATIVE.store(raw, Ordering::Release);
                window = Some(handle);
            }
            let Some(handle) = window else { continue };
            // DWM can synchronously dispatch window messages. Do not hold
            // a GPUI entity or bridge borrow while negotiating the backdrop.
            let raw = HWND_NATIVE.load(Ordering::Acquire);
            let dirty = hwnd::take_policy_change();
            let finish = surface.prepare(raw, &frame, dirty);
            let contour = frame.background == Some(PanelBackground::Acrylic)
                || finish.cover.is_some();
            let owner = (frame.background == Some(PanelBackground::Glass)
                && granted(epoch)
                && !finish.acrylic
                && finish.cover.is_none())
                .then(|| optics::Owner::new(raw, epoch, frame.style_revision));
            let proof = glass.prepare(owner, dirty);
            let Ok((groups, rows)) = handle.update(cx, |dock, _, cx| {
                dock.update(frame, finish, proof, cx)
            }) else {
                glass.stop();
                send(&proxy, Event::Failed(epoch));
                continue;
            };
            if !owns(epoch) {
                glass.stop();
                continue;
            }
            if !hwnd::place(raw, anchor, groups, rows, contour) {
                glass.stop();
                send(&proxy, Event::Failed(epoch));
                continue;
            }
            if let Some(owner) = owner && rows == 0 && !picker_open() {
                glass.present(owner);
            } else {
                glass.stop();
            }
            if owns(epoch) && PLACED.swap(epoch, Ordering::AcqRel) != epoch {
                let _ = handle.update(cx, |_, _, cx| cx.notify());
            }
        }
        glass.stop();
        // Shutdown or permanent fallback releases the dormant tool window
        // and its decoded artwork on the GPUI owner thread.
        if let Some(handle) = window {
            let _ = handle.update(cx, |dock, w, cx| {
                dock.release(cx);
                w.remove_window();
            });
        }
    })
    .detach()
}

#[cfg(test)]
mod gpui_dock_material_tests {
    use super::*;

    #[test]
    fn native_settings_need_distinct_glass_permission_and_never_take_over_comparison() {
        use PanelBackground::*;
        for background in [Black, White, Acrylic] {
            assert!(supported(background, true));
            assert!(model::replacement_at_startup(supported(background, true), None, None, false));
            assert!(!model::replacement_at_startup(supported(background, true), Some("0"), None, false));
            assert!(!model::replacement_at_startup(supported(background, true), None, Some("1"), false));
        }
        assert!(!supported(Acrylic, false));
        assert!(!supported_with_permission(Glass, true, false));
        assert!(supported_with_permission(Glass, true, true));
        for allowed in [false, true] {
            assert!(!supported_with_permission(Glass, false, allowed));
        }
    }

    #[test]
    fn same_palette_switches_and_round_trips_invalidate_old_frame_proof() {
        let mut f = Frame::default();
        assert!(f.set_style(ThemeMode::Dark, PanelBackground::Black));
        let start = f.style_revision;
        assert!(f.set_style(ThemeMode::Dark, PanelBackground::Acrylic));
        assert!(!f.set_style(ThemeMode::Dark, PanelBackground::Acrylic));
        assert!(f.set_style(ThemeMode::Dark, PanelBackground::Black));
        assert_eq!(f.style_revision, start + 2);
        assert!(f.set_style(ThemeMode::Dark, PanelBackground::Glass));
        assert!(f.set_style(ThemeMode::Dark, PanelBackground::Black));
        assert_eq!(f.style_revision, start + 4);
        assert!(f.set_style(ThemeMode::Light, PanelBackground::White));
    }
}
