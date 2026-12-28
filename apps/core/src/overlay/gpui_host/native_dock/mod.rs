//! Native running-app strip on the shared desktop GPUI loop.
//! Preparation is invisible. Only the Tao coordinator can reveal a painted
//! presentation. The runtime owns Explorer and its independent recovery route.
mod hwnd;
mod label;
pub(crate) mod quick;
pub(crate) mod switcher;
mod thumbnail;
mod reserve;
mod model;
pub(crate) use model::current_turn;
mod view;

use super::{SharedState, ThemeMode};
use crate::config::PanelBackground;
use crate::dock_snapshot::{DockAction, DockSnapshot, DockTarget};
use crate::overlay::host::UiCommand;
use crate::overlay::shell_surface::recovery::{Access, Challenge, Guard};
use std::time::{Duration, Instant};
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
    Quick(u32, quick::Request),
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
static RECREATE: AtomicBool = AtomicBool::new(false);
const RETRY_DELAY: Duration = Duration::from_secs(2);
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

pub(crate) fn outside_visible_shape(raw: isize, x: i32, y: i32) -> bool {
    visible_hwnd() == Some(raw)
        && hwnd::screen_click_outside(raw, windows_sys::Win32::Foundation::POINT { x, y })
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
/// The feature-enabled build never starts a legacy Dock presenter. This
/// selects a renderer, not a lease: ShellMode still controls whether the
/// Dock is enabled and whether its preview may touch Explorer.
pub(crate) fn replacement_requested() -> bool { true }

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
    failed_at: Mutex<Option<Instant>>,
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
    if !probe.failed_at.lock().is_ok_and(|failure| retry_ready(*failure, now)) {
        return Access::Lost;
    }
    // Losing the verified window, its display, or its DPI must fail open,
    // even while the strip is parked and cannot report visible frames.
    let stale_display = {
        let Ok(stamp) = probe.presented.lock() else { return Access::Lost };
        stamp.is_some() && *stamp != hwnd::display_stamp(HWND_NATIVE.load(Ordering::Acquire))
    };
    let granted = GRANTED.load(Ordering::Acquire);
    if stale_display || (granted != 0 && owns(granted) && !can_dispatch(granted)) {
        // Refuse the lease on this tick and clear the obsolete display proof.
        // The runtime sends DockMode(false), then obtains a fresh owner
        // challenge and paint before it asks Explorer to hide again.
        reset_replacement();
        return Access::Lost;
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

pub(crate) fn requested() -> bool { replacement_requested() }

pub(crate) fn candidate(state: &SharedState) -> bool {
    requested()
        && !super::launcher_unavailable()
        && !FAILED.load(Ordering::Acquire)
        && state.lock().is_ok()
}
pub(crate) fn begin(state: &SharedState, anchor: isize, epoch: u32) -> bool {
    if !candidate(state)
        || !lease_probe().failed_at.lock().is_ok_and(|failure| retry_ready(*failure, Instant::now()))
    {
        cancel();
        return false;
    }
    let Ok(s) = state.lock() else { return false };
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
        if crate::overlay::refraction::dock::explicitly_enabled() { wake_if_open(); }
        true
    } else {
        GRANTED.store(0, Ordering::Release);
        hwnd::conceal(raw);
        false
    }
}
pub(crate) fn glass_owner(raw: isize, epoch: u32) -> bool {
    visible_hwnd() == Some(raw)
        && can_dispatch(epoch)
        && bridge().value.lock().is_ok_and(|f| {
            f.epoch == epoch && f.background == Some(PanelBackground::Glass)
        })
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
    switcher::finish(false);
    OPEN_PICKER.store(0, Ordering::Release);
    let previous = DESIRED.swap(0, Ordering::AcqRel);
    PLACED.store(0, Ordering::Release);
    GRANTED.store(0, Ordering::Release);
    let raw = HWND_NATIVE.load(Ordering::Acquire);
    hwnd::conceal(raw);
    if raw != 0 {
        // Force one transparent GPUI frame into the hidden window's swap
        // chain so uncloaking never displays the previous content first.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                raw as _,
                0x0400 + 5, // WM_USER + 5, GPUI force update
                0,
                0,
            )
        };
    }
    if previous != 0 {
        let _ = bridge().tx.try_send(());
    }
}
fn retry_ready(failed_at: Option<Instant>, now: Instant) -> bool {
    failed_at.is_none_or(|at| now.saturating_duration_since(at) >= RETRY_DELAY)
}

/// Window, placement and paint failures don't terminate the GPUI owner.
/// Retire only this presentation, give Explorer back, and retry on a
/// later runtime tick. A user restore or terminal owner loss still wins.
pub(crate) fn retry_presentation(epoch: u32) -> bool {
    if !owns(epoch) {
        return false;
    }
    *lease_probe().failed_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
    reset_replacement();
    RECREATE.store(true, Ordering::Release);
    cancel();
    true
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
/// Reserve the bottom work-area edge while the Dock is always visible and the
/// user has not enabled auto-hide. Called from the runtime UI thread.
pub(crate) fn sync_work_area(on: bool) {
    reserve::sync(HWND_NATIVE.load(Ordering::Acquire), on);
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
                // GPUI still clears its premultiplied DComp target to alpha zero.
                // Transparent would also install a competing Win32 accent.
                window_background: WindowBackgroundAppearance::Opaque,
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
        if super::visibility::take_closed_owner(&mut own, &cx.windows())
            && HWND_NATIVE.compare_exchange(raw, 0, Ordering::AcqRel, Ordering::Acquire).is_ok()
        {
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
        while rx.recv().await.is_ok() {
            if (RECREATE.swap(false, Ordering::AcqRel) || HWND_NATIVE.load(Ordering::Acquire) == 0)
                && let Some(stale) = window.take()
            {
                // Clear published ownership before destroying the old HWND.
                // Its close callback must not retire a later presentation.
                HWND_NATIVE.store(0, Ordering::Release);
                let _ = stale.update(cx, |dock, w, cx| {
                    dock.release(cx);
                    w.remove_window();
                });
            }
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
                if !active() {
                    hwnd::park(HWND_NATIVE.load(Ordering::Acquire));
                    if let Some(handle) = window {
                        let _ = handle.update(cx, |dock, _, _| dock.stop_lens());
                    }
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
            let raw = HWND_NATIVE.load(Ordering::Acquire);
            let exclude = frame.background == Some(PanelBackground::Glass)
                && crate::overlay::refraction::dock::explicitly_enabled();
            if crate::overlay::refraction::launcher::capture_excluded(raw) != exclude {
                crate::overlay::refraction::set_capture_exclusion(raw, exclude);
            }
            let Ok((groups, rows, max_rows, hold, preview, quick_rows)) = handle.update(cx, |dock, _, cx| dock.update(frame, cx)) else {
                send(&proxy, Event::Failed(epoch));
                continue;
            };
            if !owns(epoch) {
                continue;
            }
            let previous_height = hwnd::menu_height();
            if !hwnd::place(HWND_NATIVE.load(Ordering::Acquire), anchor, groups, rows, max_rows, hold, preview, quick_rows) {
                send(&proxy, Event::Failed(epoch));
                continue;
            }
            if owns(epoch) && (PLACED.swap(epoch, Ordering::AcqRel) != epoch
                || previous_height != hwnd::menu_height())
            {
                let _ = handle.update(cx, |_, _, cx| cx.notify());
            }
        }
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
    fn native_dock_transient_failure_has_bounded_retry_delay() {
        let now = Instant::now();
        assert!(retry_ready(None, now));
        assert!(!retry_ready(Some(now), now));
        assert!(!retry_ready(Some(now), now + Duration::from_millis(1999)));
        assert!(retry_ready(Some(now), now + RETRY_DELAY));
    }

    #[test]
    fn gpui_dock_has_native_ownership_for_all_settings_themes() {
        use PanelBackground::*;
        assert!(replacement_requested());
        assert!(requested());
        for background in [Black, White, Acrylic, Glass] {
            let mut frame = Frame::default();
            assert!(frame.set_style(ThemeMode::Dark, background));
            assert_eq!(frame.background, Some(background));
        }
    }

    #[test]
    fn same_palette_switches_and_round_trips_invalidate_old_frame_proof() {
        use PanelBackground::*;
        let mut f = Frame::default();
        assert!(f.set_style(ThemeMode::Dark, Black));
        let start = f.style_revision;
        assert!(f.set_style(ThemeMode::Dark, Acrylic));
        assert!(!f.set_style(ThemeMode::Dark, Acrylic));
        assert!(f.set_style(ThemeMode::Dark, Glass));
        assert!(f.set_style(ThemeMode::Dark, Black));
        assert_eq!(f.style_revision, start + 3);
        assert!(f.set_style(ThemeMode::Light, White));
    }
}
