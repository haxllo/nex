//! Operations here run only on the GPUI owner thread. Win32 dispatches DPI
//! changes synchronously during SetWindowPos; never hold a RefCell borrow
//! across that call, and let the GPUI window proc see the original message.
mod chrome;
pub(super) use chrome::{changed as edge_changed, panel};

use super::motion;
use super::owned_geometry::{self as geometry, Rect};
use crate::config::PanelBackground;
use super::super::model::LauncherEntry;
use std::time::{Duration, Instant};
use crate::overlay::refraction::launcher;
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            GetClientRect, GetCursorPos, GetWindowRect, HWND_TOPMOST, PostMessageW, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, WM_APP,
            WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED, WM_SETTINGCHANGE,
            WM_THEMECHANGED,
        },
    },
};

const RELAYOUT: u32 = WM_APP + 0x3a1;
#[derive(Clone, Copy)]
struct HeightMotion {
    from: f64,
    to: f64,
    started: Instant,
}

impl HeightMotion {
    fn sample(self, now: Instant) -> (f64, bool) {
        let (t, done) = motion::progress(self.started, now, motion::GEOMETRY);
        (self.from + (self.to - self.from) * f64::from(t), done)
    }
}

#[derive(Clone, Copy)]
struct RevealMotion {
    entry: LauncherEntry,
    requested: Instant,
    started: Option<Instant>,
}

impl RevealMotion {
    fn sample(self, now: Instant) -> (f32, bool) {
        self.started.map_or((0., false), |start| motion::progress(start, now, motion::LAUNCHER_REVEAL))
    }
}

#[derive(Clone, Copy)]
struct Session {
    hwnd: isize,
    monitor: isize,
    /// Target client height in DIP requested by the rendered content.
    desired: f64,
    /// Current animated (or settled) client height in DIP.
    shown: f64,
    motion: Option<HeightMotion>,
    reveal: Option<RevealMotion>,
    applied: Option<Rect>,
    background: Option<PanelBackground>,
}
thread_local! {
    static ACTIVE: Cell<Option<Session>> = const { Cell::new(None) };
    static STYLE: Cell<PanelBackground> = const { Cell::new(PanelBackground::Black) };
    static OPTICAL_PERMIT: Cell<bool> = const { Cell::new(false) };
    static EXCLUDED: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn custom_edge() -> bool { chrome::custom() }

/// The first GPUI draw can precede installation of the custom contour.
/// Reserve the slot now, but bind only after apply() verifies the contour.
pub(super) fn optics_requested() -> bool {
    launcher::requested(PanelBackground::Glass, EXCLUDED.get())
        && !launcher::failed()
        && super::owner_hwnd().is_some_and(crate::overlay::bar::native::acrylic_allowed)
}

pub(super) fn optics_selected() -> bool {
    chrome::custom() && optics_requested()
}

pub(super) fn set_capture_excluded(excluded: bool) {
    EXCLUDED.set(excluded);
}

// A live material change may preserve both palette and height. Coalesce with
// placement instead of changing the window region inside GPUI's state update.
pub(super) fn request_material(background: PanelBackground, allow_optics: bool) {
    let style_changed = STYLE.replace(background) != background;
    let allow_optics = allow_optics && background == PanelBackground::Glass;
    let previous_permit = OPTICAL_PERMIT.replace(allow_optics);
    if (style_changed || previous_permit != allow_optics)
        && let Some(mut s) = ACTIVE.get()
    {
        // `apply` publishes or retires the live glass plan for this material.
        // A live lens keeps running until the posted placement decides.
        s.applied = None;
        if s.reveal.is_some_and(|m| m.started.is_some()) {
            s.reveal = None;
        }
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
    }
}

unsafe extern "system" fn geometry_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == RELAYOUT {
        if let Some(s) = ACTIVE.get().filter(|s| s.hwnd == hwnd as isize) {
            if !apply(s, false) {
                launcher::stop();
            }
        }
        return 0;
    }
    if matches!(msg, WM_DISPLAYCHANGE | WM_DWMCOMPOSITIONCHANGED) {
        launcher::stop();
    }
    let result = unsafe { DefSubclassProc(hwnd, msg, w, l) };
    if matches!(
        msg,
        WM_DPICHANGED
            | WM_DISPLAYCHANGE
            | WM_SETTINGCHANGE
            | WM_DWMCOMPOSITIONCHANGED
            | WM_THEMECHANGED
    ) && let Some(mut s) = ACTIVE.get()
    {
        s.applied = None;
        s.reveal = None;
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(hwnd, RELAYOUT, 0, 0) };
    }
    result
}

pub(super) fn install(hwnd: isize) -> bool {
    unsafe { SetWindowSubclass(hwnd as _, Some(geometry_proc), 0x357, 0) != 0 }
}
pub(super) fn hide() {
    OPTICAL_PERMIT.set(false);
    launcher::stop();
    ACTIVE.set(None);
}

/// Whether the launcher session is placed/shown. Frames painted while hidden
/// stay fully transparent so reshown windows never flash a stale panel.
pub(super) fn is_active() -> bool {
    ACTIVE.get().is_some()
}

pub(super) fn show(hwnd: isize, desired: f64, entry: LauncherEntry) -> bool {
    let mut cursor = POINT::default();
    let monitor = unsafe {
        if GetCursorPos(&mut cursor) != 0 {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST)
        }
    };
    let session = Session {
        hwnd,
        monitor: monitor as isize,
        desired,
        shown: desired,
        motion: None,
        reveal: (entry != LauncherEntry::Direct && crate::overlay::platform::animations_enabled())
            .then(|| RevealMotion { entry, requested: Instant::now(), started: None }),
        applied: None,
        background: None,
    };
    apply(session, true)
}

// Called by render only when visible. Post instead of moving an HWND while
// GPUI is laying out an element. Several updates collapse to the latest size.
// A height change is tweened over 160 ms ease-out (same curve as the lens
// curvature morph); retargeting mid-flight starts from the sampled height.
pub(super) fn request_height(desired: f64) {
    let Some(mut s) = ACTIVE.get() else { return };
    if s.desired == desired {
        return;
    }
    s.reveal = None;
    let now = Instant::now();
    let current = match s.motion {
        Some(m) => {
            let (h, done) = m.sample(now);
            if done {
                s.motion = None;
                m.to
            } else {
                h
            }
        }
        None => s.shown,
    };
    s.desired = desired;
    let animate = crate::overlay::platform::animations_enabled()
        && s.applied.is_some()
        && (current - desired).abs() > 0.01;
    if animate {
        s.motion = Some(HeightMotion { from: current, to: desired, started: now });
        s.shown = current;
    } else {
        s.motion = None;
        s.shown = desired;
    }
    ACTIVE.set(Some(s));
    unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
}

/// Advance an in-flight Launcher height transition on the owner thread.
/// Posts a relayout for the sampled height and returns whether another frame
/// is needed, so `Render` can request the next animation frame.
pub(super) fn advance_motion(now: Instant) -> bool {
    let Some(mut s) = ACTIVE.get() else { return false };
    let Some(m) = s.motion else { return false };
    let (h, done) = m.sample(now);
    s.shown = if done { m.to } else { h };
    if done {
        s.motion = None;
    }
    ACTIVE.set(Some(s));
    unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
    !done
}

/// Key input can interrupt even a still-pending optical reveal. Posting a
/// relayout keeps the owner HWND out of GPUI's current event/layout stack.
pub(super) fn finish_reveal() {
    let Some(mut s) = ACTIVE.get() else { return };
    if s.reveal.take().is_some() {
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
    }
}

/// Start from the first usable face, not a guessed Glass frame. If material
/// readiness takes the whole motion budget, skip the flight altogether so a
/// slow capture never adds a second visible wait.
pub(super) fn advance_reveal(now: Instant, ready: bool) -> bool {
    let Some(mut s) = ACTIVE.get() else { return false };
    let Some(mut m) = s.reveal else { return false };
    if m.started.is_none() {
        if now.saturating_duration_since(m.requested) >= motion::LAUNCHER_REVEAL {
            finish_reveal();
            return false;
        }
        if !ready {
            return true;
        }
        m.started = Some(now);
    }
    let (_, done) = m.sample(now);
    s.reveal = (!done).then_some(m);
    ACTIVE.set(Some(s));
    unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
    !done
}

// Installing a region can synchronously change the non-client insets. Allow
// one pass using those new measurements before declaring real placement loss.
// Both the initial reveal and a visible relayout use this same bounded path.
fn settle_client(
    target: Rect,
    mut measure: impl FnMut() -> Option<(Rect, Rect)>,
    mut position: impl FnMut(Rect) -> bool,
    mut style: impl FnMut(Rect, Rect) -> bool,
) -> bool {
    for _ in 0..2 {
        for _ in 0..2 {
            let Some((frame, client)) = measure() else { return false };
            if client == target {
                break;
            }
            let Some(outer) = geometry::outer_for_client(target, frame, client) else {
                return false;
            };
            if !position(outer) {
                return false;
            }
        }
        let Some((frame, client)) = measure() else { return false };
        if client != target || !style(frame, client) {
            return false;
        }
        // The mask is window-relative. An outer-only change needs a fresh
        // contour too, even when Windows preserved the requested client.
        if measure() == Some((frame, target)) {
            return true;
        }
    }
    false
}

fn apply(mut s: Session, reveal: bool) -> bool {
    let hwnd = s.hwnd as HWND;
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(s.monitor as _, &mut info) == 0 {
            s.monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) as isize;
            if GetMonitorInfoW(s.monitor as _, &mut info) == 0 {
                return false;
            }
        }
        let w = info.rcWork;
        let work = Rect {
            left: w.left,
            top: w.top,
            width: w.right.saturating_sub(w.left),
            height: w.bottom.saturating_sub(w.top),
        };
        let on_monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) as isize == s.monitor;
        // A cold HWND can have no usable client rect. On mixed-DPI reopen
        // the HWND can also retain the previous monitor's custom frame. Give
        // it a real hidden size on the new monitor before measuring anything.
        if reveal
            && (!on_monitor
                || !measured_rects(hwnd).is_some_and(|(_, c)| c.width > 0 && c.height > 0))
        {
            let (mut x, mut y) = (0, 0);
            let estimate = if GetDpiForMonitor(s.monitor as _, MDT_EFFECTIVE_DPI, &mut x, &mut y)
                >= 0
                && x != 0
            {
                x
            } else {
                96
            };
            let Some(seed) = geometry::placement(work, estimate, s.desired) else {
                return false;
            };
            if !position_without_activation(hwnd, seed) {
                return false;
            }
        }
        // Use the settled window DPI, not the old HWND's or the estimate used
        // to reach the new monitor. GPUI handles WM_DPICHANGED synchronously.
        let dpi = GetDpiForWindow(hwnd);
        if reveal {
            // The reveal lands on the content's settled height; never replay a
            // stale height tween from before the hide.
            s.motion = None;
            s.shown = s.desired;
        } else if let Some(m) = s.motion {
            let (h, done) = m.sample(Instant::now());
            s.shown = if done { m.to } else { h };
            if done {
                s.motion = None;
            }
        }
        let Some(settled) = geometry::placement(work, dpi, s.shown) else {
            return false;
        };
        let target = if let Some(m) = s.reveal {
            let (p, done) = m.sample(Instant::now());
            if done { s.reveal = None; }
            geometry::reveal_placement(work, settled, m.entry, p)
        } else {
            settled
        };
        if !reveal && s.applied == Some(target) {
            ACTIVE.set(Some(s));
            return true;
        }
        let translated = !reveal && s.applied.is_some_and(|previous| {
            (previous.width, previous.height) == (target.width, target.height)
                && previous.left == target.left && previous.top != target.top
        });
        s.applied = None;
        ACTIVE.set(Some(s));

        if !settle_client(
            target,
            || measured_rects(hwnd),
            |outer| {
                if translated && measured_rects(hwnd).is_some_and(|(frame, _)| {
                    (frame.width, frame.height) == (outer.width, outer.height)
                }) {
                    SetWindowPos(hwnd, std::ptr::null_mut(), outer.left, outer.top, 0, 0,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE) != 0
                } else {
                    position_without_activation(hwnd, outer)
                }
            },
            |frame, client| chrome::apply(hwnd, frame, client, dpi),
        ) {
            crate::logging::warn(
                "[gpui] native client bounds did not settle after frame adjustment",
            );
            return false;
        }
        if reveal {
            // The initial/cross-monitor placement and correction above took
            // place while hidden. Reveal without resizing or targeting input.
            if SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) == 0
            {
                return false;
            }
            crate::logging::info(&format!(
                "[gpui] native client={}x{}px dpi={dpi}",
                target.width, target.height
            ));
        }
        // Eligibility controls the lower tree only. It cannot tear down
        // the owner, or change the frame on a solid Glass/Acrylic fallback.
        let background = STYLE.get();
        // A policy/geometry notification can arrive before GPUI's next draw.
        // Only that draw may permit optics after clipped Acrylic has released
        // the same lower target; `optics_selected()` is the policy and
        // capture-exclusion gate.
        let material = background == PanelBackground::Glass
            && OPTICAL_PERMIT.get()
            && optics_selected();
        // Publishing a plan is only geometry: the lens itself starts from
        // GPUI's draw once the Acrylic layer has released the same target.
        let optical = material;
        if reveal || s.background != Some(background) {
            let surface = if material {
                "solid-until-presented"
            } else if background == PanelBackground::Glass {
                "capture-free-fallback-requested"
            } else if background == PanelBackground::Acrylic {
                "clipped-acrylic-requested"
            } else {
                "solid"
            };
            crate::logging::info(&format!(
                "[gpui] launcher owner=gpui background={background:?} surface={surface}"
            ));
        }
        if optical {
            launcher::present(
                s.hwnd,
                s.monitor,
                info.rcMonitor,
                (target.left, target.top, target.width, target.height),
                dpi,
                background,
            );
        } else if background != PanelBackground::Glass || !launcher::failed() {
            // A failed Glass lens stays latched on its Acrylic fallback until
            // hide, a material change or a display change retires it, so an
            // unavailable capture is not retried on every placement.
            launcher::stop();
        }
        s.background = Some(background);
        s.applied = Some(target);
        ACTIVE.set(Some(s));
        true
    }
}

fn position_without_activation(hwnd: HWND, outer: Rect) -> bool {
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            outer.left,
            outer.top,
            outer.width,
            outer.height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        ) != 0
    }
}

/// Unlike AdjustWindowRectExForDpi, this includes GPUI's custom client-area
/// calculation. Both rects are in the same owner-thread screen coordinates.
fn measured_rects(hwnd: HWND) -> Option<(Rect, Rect)> {
    let mut frame = RECT::default();
    let mut client = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut frame) == 0
            || GetClientRect(hwnd, &mut client) == 0
            || ClientToScreen(hwnd, &mut origin) == 0
        {
            return None;
        }
    }
    Some((
        Rect {
            left: frame.left,
            top: frame.top,
            width: frame.right - frame.left,
            height: frame.bottom - frame.top,
        },
        Rect {
            left: origin.x,
            top: origin.y,
            width: client.right - client.left,
            height: client.bottom - client.top,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_motion_glides_and_retargets_from_the_sampled_value() {
        let start = Instant::now();
        let motion = HeightMotion { from: 60.0, to: 420.0, started: start };
        let (start_h, done) = motion.sample(start);
        assert!((start_h - 60.0).abs() < 1e-3 && !done);
        let (mid, done) = motion.sample(start + motion::GEOMETRY / 2);
        assert!(mid > 60.0 && mid < 420.0 && !done);
        assert_eq!(motion.sample(start + motion::GEOMETRY + Duration::from_millis(1)), (420.0, true));
        let redirected = HeightMotion { from: mid, to: 180.0, started: start + motion::GEOMETRY / 2 };
        assert_eq!(redirected.sample(start + motion::GEOMETRY / 2).0, mid);
    }

    #[test]
    fn gpui_client_rechecks_insets_after_chrome_but_never_accepts_unstable_bounds() {
        let target = Rect { left: -960, top: 120, width: 950, height: 75 };
        for unstable in [false, true] {
            let rects = Cell::new((target, target));
            let mut commits = 0;
            let placed = settle_client(
                target,
                || Some(rects.get()),
                |outer| {
                    // Correct for a one-pixel top inset added by the first commit.
                    assert_eq!(outer.top, target.top - 1);
                    assert_eq!(outer.height, target.height + 1);
                    rects.set((outer, target));
                    true
                },
                |frame, client| {
                    commits += 1;
                    assert_eq!(client, target);
                    if commits == 1 || unstable {
                        let shifted = Rect {
                            top: client.top + 1,
                            height: client.height - 1,
                            ..client
                        };
                        rects.set((frame, shifted));
                    }
                    true
                },
            );
            assert_eq!(commits, 2);
            assert_eq!(placed, !unstable);
        }
    }
}
