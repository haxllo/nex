//! Operations here run only on the GPUI owner thread. Win32 dispatches DPI
//! changes synchronously during SetWindowPos; never hold a RefCell borrow
//! across that call, and let the GPUI window proc see the original message.
mod chrome;
pub(super) use chrome::{changed as edge_changed, panel};

use super::{motion, launcher_surface::Face};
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
        Input::KeyboardAndMouse::{EnableWindow, GetCapture, GetFocus, IsWindowEnabled, ReleaseCapture, SetFocus},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::{
            GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowRect, HWND_TOPMOST,
            HTTRANSPARENT, IsChild, IsWindowVisible, KillTimer, MA_NOACTIVATE, PostMessageW,
            SW_HIDE, SetTimer, ShowWindow, WindowFromPoint, SWP_NOACTIVATE,
            SWP_HIDEWINDOW, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, WM_APP,
            WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED, WM_SETTINGCHANGE,
            WM_THEMECHANGED, WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_MBUTTONDOWN, WM_XBUTTONDOWN,
            WM_TIMER, WM_NCHITTEST, WM_MOUSEACTIVATE,
        },
    },
};

const RELAYOUT: u32 = WM_APP + 0x3a1;
const CANCEL_CLOSE: u32 = WM_APP + 0x3a3;
// Private, generation-independent tick: a queued old timer never owns a
// future HWND/session. Only the current ACTIVE close can consume it.
const CLOSE_TIMER: usize = 0x3a2;
// Private reveal tick; same generation-independent contract as CLOSE_TIMER.
const REVEAL_TIMER: usize = 0x3a4;
// USER_TIMER_MINIMUM. A 16 ms request can miss the first 15.6 ms Windows
// timer boundary. Advance from elapsed time, never a count of messages.
const MOTION_TICK_MS: u32 = 10;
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
    /// Set by Render when the usable face exists. The owner timer presents an
    /// explicit progress-0 frame first, then starts the animation clock.
    ready: bool,
    started: Option<Instant>,
    seed: Option<ReopenSeed>,
}

impl RevealMotion {
    /// Geometry and opacity share one smooth progress curve and one clock so
    /// every frame moves and fades together instead of using mismatched
    /// timing curves.
    fn sample(self, now: Instant) -> (f32, bool) {
        let Some(start) = self.started else { return (0., false) };
        let remaining = 1. - self.seed.map_or(0., |s| s.fade);
        let duration = motion::LAUNCHER_REVEAL.mul_f32(remaining.clamp(0.22, 1.));
        let (t, done) = motion::linear_progress(start, now, duration);
        (motion::smoothstep(t), done)
    }

    fn fade(self, now: Instant) -> f32 {
        if self.started.is_none() { return 0.; }
        let from = self.seed.map_or(0., |s| s.fade);
        from + (1. - from) * self.sample(now).0
    }
}

#[derive(Clone, Copy)]
pub(super) struct ReopenSeed {
    entry: LauncherEntry,
    monitor: isize,
    dpi: u32,
    client: Rect,
    sheet: Rect,
    fade: f32,
}

impl ReopenSeed {
    fn matches(self, entry: LauncherEntry, monitor: isize, dpi: u32, target: Rect) -> bool {
        self.entry == entry && self.monitor == monitor && self.dpi == dpi
            && (self.client.width, self.client.height) == (target.width, target.height)
    }
}

#[derive(Clone, Copy)]
struct CloseMotion {
    id: u32,
    from_client: Rect,
    to_client: Rect,
    from_sheet: Rect,
    to_sheet: Rect,
    started: Instant,
    duration: Duration,
    from_fade: f32,
    face: Face,
    policy_revision: usize,
}

impl CloseMotion {
    fn sample(self, now: Instant) -> (Rect, Rect, bool) {
        let (t, done) = motion::linear_progress(self.started, now, self.duration);
        // The reverse uses the same smooth clock for geometry and fade so the
        // shape and opacity leave and return together.
        let p = motion::smoothstep(t);
        (geometry::mix_rect(self.from_client, self.to_client, p),
         geometry::mix_rect(self.from_sheet, self.to_sheet, p), done)
    }

    fn fade(self, now: Instant) -> f32 {
        let (t, _) = motion::linear_progress(self.started, now, self.duration);
        self.from_fade * (1.0 - motion::smoothstep(t))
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
    entry: LauncherEntry,
    reveal: Option<RevealMotion>,
    close: Option<CloseMotion>,
    applied: Option<Rect>,
    sheet: Option<Rect>,
    fade: f32,
    shown_at: Instant,
    retried_at: Instant,
    retried_failure: bool,
    background: Option<PanelBackground>,
}
thread_local! {
    static ACTIVE: Cell<Option<Session>> = const { Cell::new(None) };
    static STYLE: Cell<PanelBackground> = const { Cell::new(PanelBackground::Black) };
    static OPTICAL_PERMIT: Cell<bool> = const { Cell::new(false) };
    static EXCLUDED: Cell<bool> = const { Cell::new(false) };
    static CLOSE_ID: Cell<u32> = const { Cell::new(0) };
}

pub(super) fn custom_edge() -> bool { chrome::custom() }

/// The first GPUI draw can precede installation of the custom contour.
/// Reserve the slot now, but bind only after apply() verifies the contour.
fn optics_policy() -> bool {
    launcher::requested(PanelBackground::Glass, EXCLUDED.get())
        && super::owner_hwnd().is_some_and(crate::overlay::bar::native::acrylic_allowed)
}

pub(super) fn optics_requested() -> bool {
    optics_policy() && !launcher::failed()
}

pub(super) fn optics_selected() -> bool {
    chrome::custom() && optics_requested()
}

/// A transient plan rejection during opening is not a user selection of
/// Acrylic. Keep the capture slot unbound for a short, bounded qualification
/// grace; permanent opt-outs and actual worker failures still fail closed.
const QUALIFY: Duration = Duration::from_millis(300);

fn qualifying(now: Instant) -> bool {
    chrome::custom() && optics_policy() && ACTIVE.get().is_some_and(|s|
        now.saturating_duration_since(s.shown_at) < QUALIFY
            && (!launcher::failed() || !s.retried_failure))
}

pub(super) fn waiting_for_optics() -> bool {
    if let Some(close) = ACTIVE.get().and_then(|s| s.close) {
        return close.face == Face::Lens;
    }
    launcher::wants_lens() || qualifying(Instant::now())
}

pub(super) fn retry_optics(now: Instant) -> bool {
    let Some(mut s) = ACTIVE.get() else { return false };
    if s.close.is_some() || STYLE.get() != PanelBackground::Glass || !qualifying(now) {
        return false;
    }
    // A very early worker rejection may be an AppBar close/retire race.
    // Allow at most one fresh receipt, only after the previous lower tree
    // has fully torn down. Every retry revalidates consent and exclusion.
    if launcher::failed() {
        if launcher::busy() { return true; }
        launcher::begin_show();
        s.retried_failure = true;
        s.applied = None;
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
        return true;
    }
    if !OPTICAL_PERMIT.get() || launcher::busy()
        || (launcher::wants_lens() && !launcher::declined())
    {
        return false;
    }
    if now.saturating_duration_since(s.retried_at) >= Duration::from_millis(32) {
        s.retried_at = now;
        s.applied = None;
        ACTIVE.set(Some(s));
        unsafe { PostMessageW(s.hwnd as _, RELAYOUT, 0, 0) };
    }
    true
}

pub(super) fn sheet() -> Option<Rect> {
    ACTIVE.get().and_then(|s| s.sheet)
}

/// Whole-surface opacity for the GPUI layer alongside the optical sheet's
/// shader fade. Read the fade published with the applied geometry so both
/// layers share one sample instead of recomputing separate clocks.
pub(super) fn reveal_ink_opacity() -> f32 {
    ACTIVE.get().map_or(1., |s| s.fade.clamp(0.0, 1.0))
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
        if s.close.is_some() {
            cancel_close();
            return;
        }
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
    if msg == CANCEL_CLOSE {
        if ACTIVE.get().and_then(|s| s.close).is_some_and(|close| close.id as usize == w) {
            hide();
        }
        return 0;
    }
    if msg == WM_TIMER && w == CLOSE_TIMER {
        advance_close(Instant::now());
        return 0;
    }
    if msg == WM_TIMER && w == REVEAL_TIMER {
        advance_reveal_tick(Instant::now());
        return 0;
    }
    if ACTIVE.get().is_some_and(|s| s.hwnd == hwnd as isize && s.close.is_some()) {
        // Disabled HWNDs are also excluded from WindowFromPoint. Keep
        // these explicit hit/activation responses as secondary safeguards.
        if msg == WM_NCHITTEST { return HTTRANSPARENT as i32 as isize; }
        if msg == WM_MOUSEACTIVATE { return MA_NOACTIVATE as isize; }
        if matches!(msg, WM_DPICHANGED | WM_DISPLAYCHANGE | WM_DWMCOMPOSITIONCHANGED
            | WM_SETTINGCHANGE | WM_THEMECHANGED)
        {
            hide();
        }
    }
    // An opacity-faded child still owns GPUI hit targets. Do not activate
    // a partly revealed control using coordinates from the travelling HWND.
    // First pointer press settles the sheet; subsequent presses use the
    // normal final coordinates. Keyboard events remain immediate.
    if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN)
        && ACTIVE.get().is_some_and(|s| s.hwnd == hwnd as isize && s.reveal.is_some())
    {
        finish_reveal();
        return 0;
    }
    if msg == RELAYOUT {
        if let Some(s) = ACTIVE.get().filter(|s| s.hwnd == hwnd as isize) {
            if !apply(s, false) {
                if s.close.is_some() { hide(); }
                else { launcher::stop(); }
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
    if let Some(s) = ACTIVE.replace(None) {
        unsafe {
            let hwnd = s.hwnd as HWND;
            KillTimer(hwnd, REVEAL_TIMER);
            if s.close.is_some() {
                KillTimer(hwnd, CLOSE_TIMER);
                // Retire the capture before hiding the actual owner; restore
                // interactive state only after the HWND is off screen.
                ShowWindow(hwnd, SW_HIDE);
                if IsWindowVisible(hwnd) != 0 {
                    SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0,
                        SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
                }
                if IsWindowVisible(hwnd) == 0 { EnableWindow(hwnd, 1); }
                PostMessageW(hwnd, 0x0400 + 5, 0, 0); // GPUI force transparent hidden frame
            }
        }
    }
}

pub(super) fn is_closing() -> bool {
    closing_face().is_some()
}

pub(super) fn closing_face() -> Option<Face> {
    ACTIVE.get().and_then(|s| s.close.map(|close| close.face))
}

/// Called by GPUI while it owns the current draw/update stack. Retire the
/// optical receipt immediately, but defer Win32 hide until the owner queue.
pub(super) fn cancel_close() {
    if let Some((s, close)) = ACTIVE.get().and_then(|s| Some((s, s.close?))) {
        launcher::stop();
        unsafe { PostMessageW(s.hwnd as _, CANCEL_CLOSE, close.id as usize, 0); }
    }
}

pub(super) fn reopen_seed(entry: LauncherEntry) -> Option<ReopenSeed> {
    let s = ACTIVE.get()?;
    if s.close.is_none() || s.entry != entry || entry == LauncherEntry::Direct {
        return None;
    }
    Some(ReopenSeed {
        entry, monitor: s.monitor, dpi: unsafe { GetDpiForWindow(s.hwnd as _) },
        client: s.applied?, sheet: s.sheet?, fade: s.fade,
    })
}

/// The foreground HWND is an asynchronous activation record, not a proof
/// of keyboard focus. Mouse-down hooks can dispatch dismissal before
/// Windows has finished activating the clicked window. Disabling an HWND
/// removes its input; require actual focus/capture readback instead.
///
/// `hit_owner` is diagnostic only: on Windows 11, `WindowFromPoint` can
/// return a disabled HWND owned by the calling thread even though Windows
/// no longer routes user input to it, so it is not a valid refusal gate.
#[derive(Clone, Copy, Debug)]
struct ExitInput {
    visible: bool,
    enabled: bool,
    owns_focus: bool,
    owns_capture: bool,
    hit_owner: bool,
    foreground: bool,
}

impl ExitInput {
    fn refusal(self) -> Option<&'static str> {
        if !self.visible { Some("owner hidden") }
        else if self.enabled { Some("owner still enabled") }
        else if self.owns_focus { Some("keyboard focus still owned") }
        else if self.owns_capture { Some("mouse capture still owned") }
        else { None }
    }
}

fn belongs_to_owner(hwnd: HWND, candidate: HWND) -> bool {
    !candidate.is_null() && (candidate == hwnd || unsafe { IsChild(hwnd, candidate) != 0 })
}

/// Called on the owning UI thread, so GetFocus/GetCapture measure our input
/// queue rather than another application's. No foreground request is made.
fn exit_input(hwnd: HWND, client: Rect, sheet: Rect) -> ExitInput {
    let point = POINT {
        x: client.left + sheet.left + sheet.width / 2,
        y: client.top + sheet.top + sheet.height / 2,
    };
    unsafe {
        ExitInput {
            visible: IsWindowVisible(hwnd) != 0,
            enabled: IsWindowEnabled(hwnd) != 0,
            owns_focus: belongs_to_owner(hwnd, GetFocus()),
            owns_capture: belongs_to_owner(hwnd, GetCapture()),
            hit_owner: belongs_to_owner(hwnd, WindowFromPoint(point)),
            foreground: GetForegroundWindow() == hwnd,
        }
    }
}

fn release_exit_input(hwnd: HWND) {
    unsafe {
        EnableWindow(hwnd, 0);
        // WM_CANCELMODE normally releases capture and EnableWindow normally
        // removes focus. Explicitly release either if GPUI still owns it.
        if belongs_to_owner(hwnd, GetCapture()) { ReleaseCapture(); }
        if belongs_to_owner(hwnd, GetFocus()) { SetFocus(std::ptr::null_mut()); }
    }
}

/// Release native input before animating a deliberate dismissal. A sync
/// hide, direct hotkey session, unavailable/transitioning material, or
/// failed native input handoff instead uses the original immediate hide.
fn close_skipped(reason: &str) -> bool {
    crate::logging::info(&format!("[gpui] launcher reverse skipped: {reason}"));
    false
}

pub(super) fn begin_close(face: Face) -> bool {
    let Some(mut s) = ACTIVE.get() else { return false; };
    let hwnd = s.hwnd as HWND;
    if s.entry == LauncherEntry::Direct || s.close.is_some() { return false; }
    if !chrome::custom() || unsafe { IsWindowVisible(hwnd) == 0 } {
        return close_skipped("native contour unavailable or owner hidden");
    }
    if !crate::overlay::platform::animations_enabled() {
        return close_skipped("Windows reduced motion");
    }
    if STYLE.get() == PanelBackground::Glass && face != Face::Lens && waiting_for_optics() {
        return close_skipped("optical frame still pending");
    }
    if face == Face::Lens && (!optics_policy() || !launcher::capture_excluded(s.hwnd)
        || launcher::ink().is_none()) {
        return close_skipped("optical policy/affinity/frame unavailable");
    }
    if face == Face::Frost && !crate::overlay::bar::native::acrylic_allowed(s.hwnd) {
        return close_skipped("Acrylic policy unavailable");
    }
    let (Some(from_client), Some(from_sheet)) = (s.applied, s.sheet) else {
        return close_skipped("no applied geometry");
    };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as _, ..Default::default() };
    if unsafe { GetMonitorInfoW(s.monitor as _, &mut info) } == 0 { return false; }
    let w = info.rcWork;
    let work = Rect { left: w.left, top: w.top, width: w.right - w.left, height: w.bottom - w.top };
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { return false; }
    // Reverse from the last applied pair, not the next theoretical clock
    // sample. Measuring travel from a mid-flight client adds a second lift.
    let Some(settled) = geometry::placement(work, dpi, s.shown) else { return false };
    let to_client = geometry::reveal_placement(work, settled, s.entry, dpi, 0.);
    let to_sheet = geometry::launcher_sheet(work, from_client, dpi, s.entry, 0.);
    let close_from_fade = s.fade.clamp(0., 1.);
    if close_from_fade == 0. { return false; }
    let duration = motion::LAUNCHER_REVEAL.mul_f32(close_from_fade.clamp(0.22, 1.));
    s.motion = None;
    s.reveal = None;
    s.fade = close_from_fade;
    unsafe { KillTimer(hwnd, REVEAL_TIMER); }
    let id = CLOSE_ID.get().wrapping_add(1);
    CLOSE_ID.set(id);
    s.close = Some(CloseMotion {
        id, from_client, to_client, from_sheet, to_sheet, started: Instant::now(), duration,
        from_fade: close_from_fade,
        face, policy_revision: crate::overlay::gpui_acrylic::revision(),
    });
    ACTIVE.set(Some(s));
    release_exit_input(hwnd);
    // EnableWindow sends synchronous messages to GPUI. A cancellation
    // during that call must not re-arm an obsolete session.
    if !ACTIVE.get().and_then(|s| s.close).is_some_and(|close| close.id == id) {
        hide();
        return close_skipped("close cancelled during input release");
    }
    let input = exit_input(hwnd, from_client, from_sheet);
    if let Some(reason) = input.refusal() {
        hide();
        return close_skipped(&format!("noninteractive exit: {reason}; {input:?}"));
    }
    if unsafe { SetTimer(hwnd, CLOSE_TIMER, MOTION_TICK_MS, None) } == 0 {
        hide();
        return close_skipped("owner close timer unavailable");
    }
    // Start the visual clock only once input release and the deadline timer
    // have been established, so the handoff cannot consume the animation.
    if let Some(mut current) = ACTIVE.get() {
        if let Some(mut close) = current.close {
            close.started = Instant::now();
            current.close = Some(close);
            ACTIVE.set(Some(current));
        }
    }
    unsafe { PostMessageW(hwnd, 0x0400 + 5, 0, 0); }
    crate::logging::info(&format!(
        "[gpui] launcher reverse started material={} duration_ms={} foreground_pending={} input={input:?}",
        face.name(), duration.as_millis(), input.foreground
    ));
    true
}

fn advance_close(now: Instant) {
    let Some(s) = ACTIVE.get() else { return; };
    let Some(close) = s.close else { return; };
    let hwnd = s.hwnd as HWND;
    let (_, _, done) = close.sample(now);
    if done {
        crate::logging::info("[gpui] launcher reverse completed");
        hide();
        return;
    }
    let input = exit_input(hwnd, s.applied.unwrap_or(close.from_client), s.sheet.unwrap_or(close.from_sheet));
    let reason = if let Some(reason) = input.refusal() { Some(reason) }
        else if !crate::overlay::platform::animations_enabled() { Some("reduced motion") }
        else if close.policy_revision != crate::overlay::gpui_acrylic::revision() { Some("policy changed") }
        else if close.face == Face::Lens && (!optics_policy() || !launcher::capture_excluded(s.hwnd)
            || launcher::ink().is_none()) { Some("optical policy/affinity/frame unavailable") }
        else if close.face == Face::Frost && !crate::overlay::bar::native::acrylic_allowed(s.hwnd) {
            Some("Acrylic policy unavailable")
        }
        // One outstanding optical frame at a time. The deadline and input
        // checks above always win, even if the GPU stops responding.
        else if launcher::defer_repaint() { return; }
        else if !apply(s, false) { Some("placement rejected") }
        else { None };
    if let Some(reason) = reason {
        crate::logging::info(&format!("[gpui] launcher reverse cancelled: {reason}; {input:?}"));
        hide();
        return;
    }
    request_motion_paint(hwnd);
}

/// Whether the launcher session is placed/shown. Frames painted while hidden
/// stay fully transparent so reshown windows never flash a stale panel.
pub(super) fn is_active() -> bool {
    ACTIVE.get().is_some()
}

pub(super) fn show(hwnd: isize, desired: f64, entry: LauncherEntry, seed: Option<ReopenSeed>) -> bool {
    // A coalesced Hide -> Show can skip the owner's Hide action. A new
    // authoritative show still needs a fresh generation and capture receipt;
    // the old lower tree must retire behind its teardown fence.
    launcher::begin_show();
    OPTICAL_PERMIT.set(false);
    let now = Instant::now();
    unsafe {
        KillTimer(hwnd as _, REVEAL_TIMER);
        KillTimer(hwnd as _, CLOSE_TIMER);
        if IsWindowEnabled(hwnd as _) == 0 {
            ShowWindow(hwnd as _, SW_HIDE);
            if IsWindowVisible(hwnd as _) != 0 { return false; }
            EnableWindow(hwnd as _, 1);
            if IsWindowEnabled(hwnd as _) == 0 { return false; }
        }
    }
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
        entry,
        close: None,
        reveal: (entry != LauncherEntry::Direct && chrome::can_morph(hwnd as _)
            && crate::overlay::platform::animations_enabled())
            .then(|| RevealMotion { entry, requested: now, ready: false, started: None, seed }),
        applied: None,
        sheet: None,
        fade: 0.0,
        shown_at: now,
        retried_at: now,
        retried_failure: false,
        background: None,
    };
    let ok = apply(session, true);
    if ok {
        let reveal = ACTIVE.get().is_some_and(|s| s.reveal.is_some());
        if reveal {
            let hwnd = hwnd as HWND;
            if unsafe { SetTimer(hwnd, REVEAL_TIMER, MOTION_TICK_MS, None) } == 0 {
                finish_reveal();
            }
        }
    }
    ok
}

// Called by render only when visible. Post instead of moving an HWND while
// GPUI is laying out an element. Several updates collapse to the latest size.
// A height change is tweened over 160 ms ease-out (same curve as the lens
// curvature morph); retargeting mid-flight starts from the sampled height.
pub(super) fn request_height(desired: f64) {
    let Some(mut s) = ACTIVE.get() else { return };
    if s.close.is_some() || s.desired == desired {
        return;
    }
    s.reveal = None;
    unsafe { KillTimer(s.hwnd as _, REVEAL_TIMER); }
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
    unsafe { KillTimer(s.hwnd as _, REVEAL_TIMER); }
    if s.reveal.take().is_some() {
        ACTIVE.set(Some(s));
        unsafe {
            PostMessageW(s.hwnd as _, RELAYOUT, 0, 0);
            PostMessageW(s.hwnd as _, 0x0400 + 5, 0, 0);
        }
    }
}

/// Called from `Render` once the first usable face is ready. It only arms the
/// zero frame; the owner timer presents progress 0 and starts the shared clock
/// on the following tick, so no geometry jump rides on the first visible frame.
pub(super) fn prime_reveal(ready: bool) {
    if !ready {
        return;
    }
    let Some(mut s) = ACTIVE.get() else { return };
    let Some(mut m) = s.reveal else { return };
    if m.started.is_none() && !m.ready {
        m.ready = true;
        s.reveal = Some(m);
        ACTIVE.set(Some(s));
        // The initial apply already published progress zero. Arm the clock
        // after this GPUI draw instead of losing a full tick to startup.
        unsafe { PostMessageW(s.hwnd as _, WM_TIMER, REVEAL_TIMER, 0); }
    }
}

/// The worker posts the matching content repaint after Present. For a
/// settled frame or a non-optical surface there is no worker to wait for.
fn request_motion_paint(hwnd: HWND) {
    if !launcher::defer_repaint() {
        unsafe { PostMessageW(hwnd, 0x0400 + 5, 0, 0); }
    }
}

fn advance_reveal_tick(now: Instant) {
    let Some(mut s) = ACTIVE.get() else { return };
    let hwnd = s.hwnd as HWND;
    let Some(mut m) = s.reveal else {
        unsafe { KillTimer(hwnd, REVEAL_TIMER); }
        return;
    };
    if m.started.is_none() {
        if now.saturating_duration_since(m.requested) >= QUALIFY {
            finish_reveal();
            return;
        }
        if !m.ready || launcher::defer_repaint() {
            if !m.ready {
                unsafe { PostMessageW(hwnd, 0x0400 + 5, 0, 0); }
            }
            return;
        }
        // Both layers have now qualified the transparent source frame.
        m.started = Some(now);
        s.reveal = Some(m);
        ACTIVE.set(Some(s));
        if m.seed.is_none() { return; }
    }
    let (_, done) = m.sample(now);
    if done {
        s.reveal = None;
        unsafe { KillTimer(hwnd, REVEAL_TIMER); }
    } else if launcher::defer_repaint() {
        return;
    }
    if !apply(s, false) {
        launcher::stop();
    }
    request_motion_paint(hwnd);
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
        let now = Instant::now();
        if reveal {
            // The reveal lands on the content's settled height; never replay a
            // stale height tween from before the hide.
            s.motion = None;
            s.shown = s.desired;
        } else if let Some(m) = s.motion {
            let (h, done) = m.sample(now);
            s.shown = if done { m.to } else { h };
            if done {
                s.motion = None;
            }
        }
        let Some(settled) = geometry::placement(work, dpi, s.shown) else {
            return false;
        };
        let (target, sheet, fade) = if let Some(m) = s.close {
            let (client, sheet, _) = m.sample(now);
            (client, sheet, m.fade(now))
        } else if let Some(mut m) = s.reveal {
            m.seed = m.seed.filter(|seed| seed.matches(m.entry, s.monitor, dpi, settled)
                && seed.client.left >= work.left && seed.client.top >= work.top
                && seed.client.left + seed.client.width <= work.left + work.width
                && seed.client.top + seed.client.height <= work.top + work.height);
            let (p, done) = m.sample(now);
            s.reveal = (!done).then_some(m);
            if done { KillTimer(hwnd, REVEAL_TIMER); }
            let fade = m.fade(now);
            if let Some(seed) = m.seed {
                (geometry::mix_rect(seed.client, settled, p),
                 geometry::mix_rect(seed.sheet, geometry::reveal_sheet(settled, dpi, LauncherEntry::Direct, 1.), p),
                 fade)
            } else {
                (geometry::reveal_placement(work, settled, m.entry, dpi, p),
                 geometry::launcher_sheet(work, settled, dpi, m.entry, p), fade)
            }
        } else {
            (settled, geometry::reveal_sheet(settled, dpi, LauncherEntry::Direct, 1.), 1.0)
        };
        let previous_fade = s.fade;
        s.fade = fade;
        if !reveal && s.applied == Some(target) && s.sheet == Some(sheet)
            && s.background == Some(STYLE.get())
            && (previous_fade - fade).abs() < 1e-4
            && (s.close.is_none() && s.reveal.is_none())
        {
            ACTIVE.set(Some(s));
            return true;
        }
        let translated = !reveal && s.applied.is_some_and(|previous| {
            (previous.width, previous.height) == (target.width, target.height)
                && previous.left == target.left && previous.top != target.top
        });
        s.applied = None;
        ACTIVE.set(Some(s));

        let settled_client = settle_client(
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
            |frame, client| chrome::apply(hwnd, frame, Rect {
                left: client.left + sheet.left,
                top: client.top + sheet.top,
                width: sheet.width,
                height: sheet.height,
            }, dpi),
        );
        // If the custom region or DWM attributes fail, snap to the exact
        // normal placement instead of leaving a partial native input mask
        // or asking the lens to follow a contour Windows did not install.
        if (!settled_client || !chrome::custom()) && s.reveal.take().is_some() {
            s.applied = None;
            return apply(s, reveal);
        }
        if !settled_client || (s.close.is_some() && (!chrome::custom() || !is_closing())) {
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
            && optics_selected()
            && s.close.is_none_or(|close| close.face == Face::Lens);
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
                (sheet.left, sheet.top, sheet.width, sheet.height),
                (s.reveal.is_some() || s.close.is_some())
                    .then(|| geometry::motion_clip(work, settled, target, dpi, s.entry)),
                dpi,
                background,
                fade,
            );
        } else if background != PanelBackground::Glass || !launcher::failed() {
            // A failed Glass lens stays latched on its Acrylic fallback until
            // hide, a material change or a display change retires it, so an
            // unavailable capture is not retried on every placement.
            launcher::stop();
        }
        s.background = Some(background);
        s.applied = Some(target);
        s.sheet = Some(sheet);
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
    fn close_handoff_accepts_pending_foreground_but_never_actual_input() {
        let released = ExitInput {
            visible: true, enabled: false, owns_focus: false,
            owns_capture: false, hit_owner: false, foreground: true,
        };
        // Windows may still report our foreground HWND while processing the
        // outside mouse-down. This no longer vetoes an input-disabled exit.
        assert_eq!(released.refusal(), None);
        assert_eq!(ExitInput { foreground: false, ..released }.refusal(), None);
        // WindowFromPoint may still name a disabled same-thread HWND on
        // Windows 11; input is already disabled, so this must not veto the
        // reverse animation.
        assert_eq!(ExitInput { hit_owner: true, ..released }.refusal(), None);
        for (state, reason) in [
            (ExitInput { visible: false, ..released }, "owner hidden"),
            (ExitInput { enabled: true, ..released }, "owner still enabled"),
            (ExitInput { owns_focus: true, ..released }, "keyboard focus still owned"),
            (ExitInput { owns_capture: true, ..released }, "mouse capture still owned"),
        ] {
            assert_eq!(state.refusal(), Some(reason));
        }
    }

    #[test]
    fn close_clock_and_seed_are_scoped_to_current_source_dimensions() {
        let from = Rect { left: 100, top: 300, width: 800, height: 500 };
        let small = Rect { left: 320, top: 468, width: 160, height: 32 };
        let target = Rect { top: 500, ..from };
        let full = Rect { left: 0, top: 0, width: 800, height: 500 };
        let now = Instant::now();
        let close = CloseMotion {
            id: 1, from_client: from, to_client: target, from_sheet: full, to_sheet: small,
            started: now, duration: motion::LAUNCHER_REVEAL, from_fade: 1.0,
            face: Face::Solid, policy_revision: 0,
        };
        assert_eq!(close.sample(now), (from, full, false));
        assert_eq!(close.fade(now), 1.0);
        assert!(close.fade(now + motion::LAUNCHER_REVEAL / 2) < 1.0);
        let (client, sheet, done) = close.sample(now + motion::LAUNCHER_REVEAL / 2);
        assert!(!done && client.top > from.top && sheet.width < full.width);
        let seed = ReopenSeed { entry: LauncherEntry::DockAllApps, monitor: 7, dpi: 96, client, sheet, fade: 0.5 };
        let resumed = RevealMotion {
            entry: seed.entry, requested: now, ready: true, started: None, seed: Some(seed),
        };
        assert_eq!(resumed.fade(now), 0.);
        let resumed = RevealMotion { started: Some(now), ..resumed };
        assert_eq!(resumed.fade(now), close.fade(now + motion::LAUNCHER_REVEAL / 2));
        assert_eq!(resumed.sample(now), (0., false));
        assert_eq!(resumed.fade(now + motion::LAUNCHER_REVEAL / 2), 1.);
        assert!(seed.matches(LauncherEntry::DockAllApps, 7, 96, from));
        assert!(!seed.matches(LauncherEntry::AppBarSearch, 7, 96, from));
        assert!(!seed.matches(LauncherEntry::Direct, 7, 96, from));
        assert!(!seed.matches(LauncherEntry::DockAllApps, 7, 144, from));
        assert!(!seed.matches(LauncherEntry::DockAllApps, 8, 96, from));
        assert!(!seed.matches(LauncherEntry::DockAllApps, 7, 96, Rect { height: 64, ..from }));
        assert_eq!(close.sample(now + motion::LAUNCHER_REVEAL), (target, small, true));
    }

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

    #[test]
    fn directional_fades_follow_the_morph_clock_and_reverse() {
        let now = Instant::now();
        let reveal = RevealMotion {
            entry: LauncherEntry::AppBarSearch,
            requested: now,
            ready: false,
            started: None,
            seed: None,
        };
        assert_eq!(reveal.fade(now), 0.0);
        let started = RevealMotion { started: Some(now), ..reveal };
        let first = started.fade(now + Duration::from_millis(16));
        assert!(first > 0.0 && first < 0.06, "first visible fade is gentle: {first}");
        let half = started.fade(now + motion::LAUNCHER_REVEAL / 2);
        assert!(half > 0.0 && half < 1.0);
        assert_eq!(started.fade(now + motion::LAUNCHER_REVEAL), 1.0);
        let (geometry, done) = started.sample(now + motion::LAUNCHER_REVEAL / 2);
        assert_eq!(geometry, half);
        assert!(!done);
        let rect = Rect { left: 0, top: 0, width: 760, height: 64 };
        let close = CloseMotion {
            id: 1, from_client: rect, to_client: rect, from_sheet: rect, to_sheet: rect,
            started: now, duration: motion::LAUNCHER_REVEAL, from_fade: half,
            face: Face::Lens, policy_revision: 0,
        };
        assert_eq!(close.fade(now), half);
        assert!(close.fade(now + motion::LAUNCHER_REVEAL / 2) < half);
        assert_eq!(close.fade(now + motion::LAUNCHER_REVEAL), 0.0);
        let (_, _, close_done) = close.sample(now + motion::LAUNCHER_REVEAL / 2);
        assert!(!close_done);
    }

}
