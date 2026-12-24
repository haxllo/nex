//! GPUI launcher and shared runtime for native desktop surfaces.
//!
//! The GPUI window owns the launcher unless a WebView rollback or comparison
//! is requested. Tao continues to dispatch raw input and auxiliary windows.

pub(super) mod native_dock;
mod launcher_surface;
pub(crate) mod motion;
pub(super) mod owned_contour;
mod owned_focus;
pub(super) mod owned_geometry;
mod owned_window;
pub(crate) mod settings;
mod visibility;

use visibility::{PanelAction, PanelCommand, PanelVisibility};

pub(super) mod mirror_input;
mod release_notes;
mod power;

use super::power_menu::Snapshot as PowerSnapshot;
mod clipboard_view;
mod media_view;
pub(super) use media_view::publish_media;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Application, Bounds, Context, Entity, Focusable,
    ImageFormat, ImageSource, IntoElement, KeyDownEvent, LineFragment, ListAlignment, ListOffset,
    ListState, Modifiers, MouseMoveEvent, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, canvas, div, img, list,
    prelude::*, px, size,
};
use raw_window_handle::HasWindowHandle;

use super::gpui_acrylic::{Client, Layout, Surface};
use super::gpui_artwork::{
    Artwork, ArtworkSlot, TILE_RADIUS_DIP, TileRasterSlot, file_image, folder_image, missing_image,
    remove_icon_assets, web_image,
};
use super::gpui_chrome::{LauncherAssets, glyph};
use super::gpui_grid::{self, Band, Direction};
use super::gpui_scrollbar::ResultsScrollbar;
use super::gpui_theme::{LauncherType, Theme, ThemeMode, initialize_launcher_typography};
use super::gpui_widgets::{ResultRowLayout, SearchInput, result_row_with_icon, tooltip};
use super::icons::IconCache;
use super::model::{
    LauncherEntry, OverlayEvent, OverlayRowRole, QuickLaunchItem, RESULT_PIN_SAVE_FAILED, SharedState, ShimState,
    quick_launch_pin_key,
};

#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetForegroundWindow, GetWindowThreadProcessId,
    HWND_TOPMOST, IsWindowVisible, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};

#[path = "gpui_result_menu.rs"]
mod result_menu;

// Packed signed client coordinates (-1, -1). This is not a screen position.
const HOVER_EXIT: isize = u32::MAX as isize;

/// A reused HWND can disappear without a pointer leave. GPUI retains the
/// cached pointer for MouseExited; route a button-free off-client move
/// through this window's own event handler instead. No cursor movement,
/// global input injection, or posted input that could race the next hover.
fn reset_hover(handle: gpui::AnyWindowHandle, cx: &mut gpui::AsyncApp) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_MOUSEMOVE};

    let raw = handle.update(cx, |_, window, _| match window.window_handle().ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(win) => Some(win.hwnd.get()),
        _ => None,
    });
    let Ok(Some(raw)) = raw else { return };

    // The Win32 handler can re-enter GPUI synchronously. Dispatch only
    // after the lookup has released all App and Window borrows.
    unsafe { SendMessageW(raw as _, WM_MOUSEMOVE, 0, HOVER_EXIT); }
    let _ = handle.update(cx, |_, window, _| window.refresh());
}

/// The GPUI window's HWND, published once the window exists.
static SPIKE_HWND: AtomicIsize = AtomicIsize::new(0);
/// The WebView2 panel HWND, used to mirror its position and size.

/// Only the GPUI owner thread applies native window commands. The sender is
/// installed before window creation, so a cold show can be queued safely.
type Packet = (PanelCommand, Option<super::host::HideAck>);
static PANEL_COMMANDS: OnceLock<async_channel::Sender<Packet>> = OnceLock::new();
static NATIVE_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Release the host from waiting even when the native runtime exits before
/// open_window (unsupported adapter, creation error, or a thread unwind).
struct OwnerGuard(Option<tao::event_loop::EventLoopProxy<super::host::UiCommand>>);
impl Drop for OwnerGuard {
    fn drop(&mut self) {
        if let Some(proxy) = self.0.take() {
            NATIVE_FAILED.store(true, Ordering::Release);
            let hwnd = SPIKE_HWND.swap(0, Ordering::AcqRel);
            if hwnd != 0 {
                owned_window::hide();
                unsafe {
                    ShowWindow(hwnd as _, SW_HIDE);
                }
            }
            let _ = proxy.send_event(super::host::UiCommand::NativeFailed);
        }
    }
}
pub(super) fn owner_hwnd() -> Option<isize> {
    let hwnd = SPIKE_HWND.load(Ordering::Acquire);
    (only_mode() && hwnd != 0).then_some(hwnd)
}

/// Consult the installed input region only on a press in the owner's frame.
/// No region (system corners/materials) retains the existing rectangle policy.
pub(super) fn inside_region(hwnd: windows_sys::Win32::Foundation::HWND, x: i32, y: i32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion, RGN_ERROR,
    };
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_null() {
            return true;
        }
        let inside = GetWindowRgn(hwnd, region) == RGN_ERROR || PtInRegion(region, x, y) != 0;
        DeleteObject(region);
        inside
    }
}

const VISIBLE_MIRROR_TICK: Duration = Duration::from_millis(16);
const HIDDEN_MIRROR_TICK: Duration = Duration::from_secs(1);

/// The native owner and mirror task share visibility on the GPUI thread.
/// A one-slot notification wakes a parked mirror without replaying stale
/// transitions, while the timer still runs low-rate cache housekeeping.
struct MirrorWake {
    visible: Rc<Cell<bool>>,
    change: async_channel::Sender<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MirrorStep {
    Visibility,
    Housekeeping,
}

impl MirrorStep {
    fn needs_state(self, changes: &super::state_bridge::Changes) -> bool {
        // Always consume before locking, even on a forced show/hide sync.
        changes.take() || self == Self::Visibility
    }
}

struct MirrorTick {
    visible: Rc<Cell<bool>>,
    change: async_channel::Receiver<()>,
}

impl MirrorWake {
    fn channel() -> (Self, MirrorTick) {
        let visible = Rc::new(Cell::new(false));
        let (tx, rx) = async_channel::bounded(1);
        (
            Self {
                visible: visible.clone(),
                change: tx,
            },
            MirrorTick {
                visible,
                change: rx,
            },
        )
    }

    fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
        let _ = self.change.try_send(());
    }
}

impl MirrorTick {
    fn interval(&self) -> Duration {
        if self.visible.get() {
            VISIBLE_MIRROR_TICK
        } else {
            HIDDEN_MIRROR_TICK
        }
    }

    async fn wait(&self, timer: impl Future<Output = ()>) -> Option<MirrorStep> {
        let mut wake = pin!(self.change.recv());
        let mut timer = pin!(timer);
        poll_fn(|cx| {
            // A transition always wins over an already-expired timer.
            // Closed means the native window owner is gone.
            if let std::task::Poll::Ready(result) = wake.as_mut().poll(cx) {
                return std::task::Poll::Ready(result.ok().map(|()| MirrorStep::Visibility));
            }
            timer.as_mut().poll(cx).map(|()| Some(MirrorStep::Housekeeping))
        })
        .await
    }
}

#[cfg(test)]
mod mirror_tick_tests {
    #[test]
    fn gpui_mirror_only_reconciles_an_idle_snapshot_on_a_visibility_wake() {
        use super::MirrorStep::{Housekeeping, Visibility};
        use crate::overlay::state_bridge::Published;

        let mut host = Published::from(0);
        let changes = host.observe();
        assert!(Housekeeping.needs_state(&changes)); // first snapshot
        for _ in 0..60 {
            assert!(!Housekeeping.needs_state(&changes));
        }
        assert!(Visibility.needs_state(&changes)); // even without a host edit
        *host += 1;
        *host += 1;
        assert!(Visibility.needs_state(&changes));
        assert!(!Housekeeping.needs_state(&changes)); // no redundant next frame
        *host += 1;
        assert!(Housekeeping.needs_state(&changes));
        assert!(!Housekeeping.needs_state(&changes));
    }

    #[test]
    fn gpui_hidden_mirror_wakes_without_waiting_for_housekeeping() {
        use super::{HIDDEN_MIRROR_TICK, MirrorStep, MirrorWake, VISIBLE_MIRROR_TICK};
        use std::future::{Future, pending, ready};
        use std::pin::pin;
        use std::task::{Context, Poll, Waker};

        let (wake, tick) = MirrorWake::channel();
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(tick.interval(), HIDDEN_MIRROR_TICK);
        let mut parked = pin!(tick.wait(pending()));
        assert_eq!(parked.as_mut().poll(&mut cx), Poll::Pending);

        wake.set_visible(true);
        assert_eq!(
            parked.as_mut().poll(&mut cx),
            Poll::Ready(Some(MirrorStep::Visibility))
        );
        assert_eq!(tick.interval(), VISIBLE_MIRROR_TICK);
        let mut visible = pin!(tick.wait(pending()));
        assert_eq!(visible.as_mut().poll(&mut cx), Poll::Pending);
        wake.set_visible(false);
        wake.set_visible(true);
        assert_eq!(
            visible.as_mut().poll(&mut cx),
            Poll::Ready(Some(MirrorStep::Visibility))
        );
        assert_eq!(tick.interval(), VISIBLE_MIRROR_TICK);
        let mut coalesced = pin!(tick.wait(pending()));
        assert_eq!(coalesced.as_mut().poll(&mut cx), Poll::Pending);
        // The owner can coalesce hide/reopen into a fresh Show even
        // while the previous state still says visible.
        wake.set_visible(true);
        assert_eq!(
            coalesced.as_mut().poll(&mut cx),
            Poll::Ready(Some(MirrorStep::Visibility))
        );

        let mut hiding = pin!(tick.wait(pending()));
        wake.set_visible(false);
        assert_eq!(
            hiding.as_mut().poll(&mut cx),
            Poll::Ready(Some(MirrorStep::Visibility))
        );
        assert_eq!(tick.interval(), HIDDEN_MIRROR_TICK);
        assert_eq!(
            pin!(tick.wait(ready(()))).poll(&mut cx),
            Poll::Ready(Some(MirrorStep::Housekeeping))
        );
        drop(wake);
        assert_eq!(pin!(tick.wait(ready(()))).poll(&mut cx), Poll::Ready(None));
    }
}

#[derive(Clone, PartialEq, Eq)]
struct RowView {
    title: String,
    subtitle: String,
    has_url: bool,
    selected: bool,
    icon_path: String,
    role: OverlayRowRole,
    kind: String,
    artwork: Artwork,
    pin: Option<PinControl>,
    /// A clipboard image's thumbnail as PNG bytes (CIQ-360). Never a data
    /// URI: nothing on the GPUI side decodes base64.
    thumbnail: Option<Thumbnail>,
    tile_size: Option<super::model::TileSize>,
    image_clip: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct PinControl {
    target: Arc<str>,
    pinned: bool,
}

struct PendingPin {
    target: Arc<str>,
    desired: bool,
    saved: crossbeam_channel::Receiver<bool>,
    accepted: bool,
    expires: Instant,
}

impl PendingPin {
    fn keep(&mut self, actual: &PinControl, now: Instant) -> bool {
        if actual.target != self.target || now >= self.expires {
            return false;
        }
        if !self.accepted {
            match self.saved.try_recv() {
                Ok(true) => self.accepted = true,
                Ok(false) | Err(crossbeam_channel::TryRecvError::Disconnected) => return false,
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
        // The reply can arrive before the new authoritative snapshot is painted.
        !self.accepted || actual.pinned != self.desired
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RowsKey {
    revision: u64,
    quick_launch_revision: u64,
    selected: usize,
    quick_launch_visible: bool,
    query_empty: bool,
    bento_view: bool,
}

impl RowsKey {
    fn from_state(state: &ShimState) -> Self {
        Self {
            revision: state.rows_revision,
            quick_launch_revision: state.quick_launch_revision,
            selected: state.selected,
            quick_launch_visible: state.quick_launch_visible,
            query_empty: state.query.is_empty(),
            bento_view: state.bento_view,
        }
    }
}

/// Thumbnail bytes and their clipboard entry id. An unchanged snapshot
/// shares the same allocation, so poll ticks do not scan the PNG bytes.
#[derive(Clone)]
struct Thumbnail {
    key: String,
    png: Arc<[u8]>,
}

impl PartialEq for Thumbnail {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && (Arc::ptr_eq(&self.png, &other.png) || self.png == other.png)
    }
}

impl Eq for Thumbnail {}

/// The rows the view shows for a host snapshot: the result list, or the
/// Quick Launch items when the list is empty, as the page does.
fn row_views(state: &ShimState) -> Vec<RowView> {
    let pinned: HashSet<_> = state
        .quick_launch_items
        .iter()
        .filter(|item| item.is_pinned)
        .map(|item| quick_launch_pin_key(&item.path))
        .collect();
    let pin_for = |index| {
        state.gpui_pin_target(index).map(|target| PinControl {
            target: Arc::from(target),
            pinned: !pinned.is_empty() && pinned.contains(&quick_launch_pin_key(target)),
        })
    };
    if state.rows.is_empty() && state.quick_launch_visible {
        return state
            .quick_launch_items
            .iter()
            .enumerate()
            .map(|(index, item)| RowView {
                title: item.title.clone(),
                subtitle: item.subtitle.clone(),
                has_url: item.kind.eq_ignore_ascii_case("bookmark"),
                selected: index == state.selected,
                icon_path: item.icon_path.clone(),
                role: OverlayRowRole::QuickLaunch,
                kind: item.kind.clone(),
                artwork: Artwork::for_row(OverlayRowRole::QuickLaunch, &item.kind, &item.path, ""),
                pin: pin_for(index),
                thumbnail: None,
                tile_size: None,
                image_clip: false,
            })
            .collect();
    }
    state
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| RowView {
            title: row.title.clone(),
            subtitle: row.path.clone(),
            has_url: row.url.as_ref().is_some_and(|url| !url.is_empty()),
            selected: index == state.selected,
            icon_path: row.icon_path.clone(),
            role: row.role,
            kind: row.kind.clone(),
            artwork: Artwork::for_row(
                row.role,
                &row.kind,
                row.url
                    .as_deref()
                    .filter(|url| !url.is_empty())
                    .unwrap_or_else(|| {
                        if row.icon_path.is_empty() {
                            &row.path
                        } else {
                            &row.icon_path
                        }
                    }),
                &row.command_kind,
            ),
            pin: pin_for(index),
            tile_size: row.tile_size,
            image_clip: row.clipboard_preview.is_some(),
            thumbnail: row.clipboard_thumbnail.as_ref().map(|thumb| Thumbnail {
                key: row.path.clone(),
                png: thumb.png.clone(),
            }),
        })
        .collect()
}

/// Most icon paths one background batch resolves. A full result list fits
/// in one or two batches; a cap keeps one slow shell extraction from holding
/// a long queue behind it.
const ICON_LOAD_BATCH: usize = 32;
/// How long a path whose background load found nothing waits before the
/// view asks again. The cache has its own failure memory; this only stops
/// the 16 ms poll from queueing the same dead path every frame.
const ICON_MISS_RETRY: Duration = Duration::from_secs(5);
/// Bound on remembered misses, like the cache's own side maps.
const ICON_MISS_LIMIT: usize = 1024;

/// Bookkeeping for icons the in-memory LRU did not have (CIQ-360). One
/// batch is in flight at a time and runs on GPUI's background executor;
/// the foreground only plans and applies.
#[derive(Default)]
struct IconLoads {
    in_flight: bool,
    missing: HashMap<String, Instant>,
}

impl IconLoads {
    /// The next batch to load, in row order and without repeats, or nothing
    /// while a batch is still running. Starting a batch marks it in flight.
    fn plan<'a>(&mut self, cold: impl IntoIterator<Item = &'a str>, now: Instant) -> Vec<String> {
        if self.in_flight {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let batch: Vec<String> = cold
            .into_iter()
            .filter(|path| !path.is_empty())
            .filter(|path| {
                self.missing
                    .get(*path)
                    .is_none_or(|at| now.saturating_duration_since(*at) >= ICON_MISS_RETRY)
            })
            .filter(|path| seen.insert(*path))
            .take(ICON_LOAD_BATCH)
            .map(str::to_string)
            .collect();
        self.in_flight = !batch.is_empty();
        batch
    }

    /// Record a finished batch: misses wait out `ICON_MISS_RETRY`.
    fn finish<'a>(&mut self, misses: impl IntoIterator<Item = &'a str>, now: Instant) {
        self.in_flight = false;
        if self.missing.len() >= ICON_MISS_LIMIT {
            self.missing.clear();
        }
        for path in misses {
            self.missing.insert(path.to_string(), now);
        }
    }
}

struct CachedImage {
    bytes: Weak<Vec<u8>>,
    image: Arc<gpui::Image>,
    tile: TileRasterSlot,
}

impl CachedImage {
    fn new(bytes: &Arc<Vec<u8>>) -> Self {
        Self {
            bytes: Arc::downgrade(bytes),
            tile: TileRasterSlot::default(),
            image: Arc::new(gpui::Image::from_bytes(
                ImageFormat::Png,
                bytes.as_ref().clone(),
            )),
        }
    }

    fn release(self, cx: &mut App) {
        self.tile.release(&self.image, cx);
        remove_icon_assets(self.image, cx);
    }

    fn matches(&self, bytes: &Arc<Vec<u8>>) -> bool {
        self.bytes.as_ptr() == Arc::as_ptr(bytes)
    }
}

struct CachedIcon {
    dark: CachedImage,
    light: Option<CachedImage>,
}

impl CachedIcon {
    fn new(bytes: &Arc<Vec<u8>>, light: Option<&Arc<Vec<u8>>>) -> Self {
        let light = light
            .filter(|light| light.as_ptr() != bytes.as_ptr())
            .map(|light| CachedImage::new(light));
        Self {
            dark: CachedImage::new(bytes),
            light,
        }
    }

    fn image_for(&self, mode: ThemeMode) -> &CachedImage {
        if mode == ThemeMode::Light {
            self.light.as_ref().unwrap_or(&self.dark)
        } else {
            &self.dark
        }
    }

    fn release(self, cx: &mut App) {
        self.dark.release(cx);
        if let Some(light) = self.light {
            light.release(cx);
        }
    }

    fn matches(&self, bytes: &Arc<Vec<u8>>, light: Option<&Arc<Vec<u8>>>) -> bool {
        let expected_light = light.filter(|light| light.as_ptr() != bytes.as_ptr());
        self.dark.matches(bytes)
            && match (&self.light, expected_light) {
                (Some(actual), Some(expected)) => actual.matches(expected),
                (None, None) => true,
                _ => false,
            }
    }
}

struct CachedThumbnail {
    source: Thumbnail,
    image: Arc<gpui::Image>,
}

/// Drop evicted icons and replacements at the same path without touching LRU order.
fn prune_icons(
    icons: &mut HashMap<String, CachedIcon>,
    cached: impl Fn(&str) -> Option<(Arc<Vec<u8>>, Option<Arc<Vec<u8>>>)>,
) -> Vec<CachedIcon> {
    let gone: Vec<String> = icons
        .iter()
        .filter(|(path, icon)| {
            !cached(path)
                .is_some_and(|(dark, light)| icon.matches(&dark, light.as_ref()))
        })
        .map(|(path, _)| path.clone())
        .collect();
    gone.into_iter()
        .filter_map(|path| icons.remove(&path))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    All,
    Apps,
    Files,
    Folders,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::All, Tab::Apps, Tab::Files, Tab::Folders];

    fn label(self) -> &'static str {
        match self {
            Tab::All => "All",
            Tab::Apps => "Apps",
            Tab::Files => "Files",
            Tab::Folders => "Folders",
        }
    }
}

/// Mirrors the page's `tabMatches` for one row.
fn tab_matches_row(tab: Tab, role: OverlayRowRole, kind: &str) -> bool {
    match role {
        OverlayRowRole::Header => tab == Tab::All,
        OverlayRowRole::Status => true,
        _ => match tab {
            Tab::All => true,
            Tab::Apps => {
                kind == "app"
                    || role == OverlayRowRole::QuickLaunch
                    || role == OverlayRowRole::ShowAllApps
            }
            Tab::Files => kind == "file",
            Tab::Folders => kind == "folder",
        },
    }
}

// Share the header height with HWND placement so the first key never shifts the baseline.
const SEARCH_HEIGHT: f32 = owned_geometry::SEARCH as f32;
const FOOTER_HEIGHT: f32 = 40.0;
const PIN_NAV_STEP: usize = 3;
const PIN_SIZE: f32 = 36.0;
const PIN_GAP: f32 = 2.0;
const PIN_NAV_WIDTH: f32 = 18.0;

fn compact_pins(items: &[QuickLaunchItem]) -> impl Iterator<Item = &QuickLaunchItem> {
    items
        .iter()
        .filter(|item| item.is_pinned && !item.path.is_empty())
}

fn pin_page_size(width: f32, count: usize) -> usize {
    // WebView parity: leave the majority of the bar to the search input.
    let available = (width - 54.0).max(0.0) * 0.4;
    let pitch = PIN_SIZE + PIN_GAP;
    let capacity = ((available + PIN_GAP) / pitch) as usize;
    if count > capacity {
        ((available - 2.0 * PIN_NAV_WIDTH + PIN_GAP) / pitch).max(1.0) as usize
    } else {
        capacity.max(1)
    }
}

fn pin_window(capacity: usize, count: usize, first: usize) -> std::ops::Range<usize> {
    let first = first.min(count.saturating_sub(capacity));
    first..(first + capacity).min(count)
}

fn reveal_pin(capacity: usize, count: usize, first: usize, selected: usize) -> usize {
    let visible = pin_window(capacity, count, first);
    if selected < visible.start {
        selected
    } else if selected >= visible.end {
        (selected + 1).saturating_sub(capacity)
    } else {
        visible.start
    }
}

fn selectable(role: OverlayRowRole) -> bool {
    !matches!(role, OverlayRowRole::Header | OverlayRowRole::Status)
}

fn step_selection(indices: &[usize], current: Option<usize>, delta: i32) -> Option<usize> {
    let position = match current.and_then(|current| indices.iter().position(|&i| i == current)) {
        Some(position) => (position as i32 + delta).clamp(0, indices.len() as i32 - 1) as usize,
        None if delta < 0 => indices.len().saturating_sub(1),
        None => 0,
    };
    indices.get(position).copied()
}

#[derive(Clone, Copy)]
enum ResultsKey {
    Step(i32),
    Grid(Direction),
    First,
    Last,
}

fn results_capture_key(key: &str, modifiers: Modifiers, grid: bool) -> Option<ResultsKey> {
    use ResultsKey::*;
    if modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.platform
        && !modifiers.function
    {
        return match key {
            "j" => Some(if grid { Grid(Direction::Down) } else { Step(1) }),
            "k" => Some(if grid { Grid(Direction::Up) } else { Step(-1) }),
            "home" => Some(First),
            "end" => Some(Last),
            _ => None,
        };
    }
    if grid && !modifiers.modified() {
        return Some(Grid(match key {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return None,
        }));
    }
    None
}

#[derive(Clone)]
struct PointerProbe {
    position: Point<Pixels>,
    target: Rc<Cell<Option<usize>>>,
}

fn pointer_probe_element(index: usize, probe: PointerProbe) -> impl IntoElement {
    // The empty absolute layer does not participate in hit testing. Its
    // paint bounds are the actual laid-out, virtualized row/tile geometry.
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if bounds.contains(&probe.position)
                && window.content_mask().bounds.contains(&probe.position)
            {
                probe.target.set(Some(index));
            }
        },
    )
    .absolute()
    .top(px(0.0))
    .left(px(0.0))
    .size_full()
}

#[derive(Debug, PartialEq, Eq)]
enum LauncherContent {
    Bare,
    Waiting,
    Filtered,
    Status(String),
    Results,
}

fn launcher_content<'a>(
    has_results: bool,
    visible_results: bool,
    notices: impl IntoIterator<Item = &'a str>,
    host_status: &str,
    content_pending: bool,
) -> LauncherContent {
    if has_results {
        return if visible_results {
            LauncherContent::Results
        } else {
            LauncherContent::Filtered
        };
    }
    // A status row belongs to the installed snapshot. Prefer it over the
    // previous host notice, which can clear in a separate state update.
    let mut lines = Vec::new();
    for line in notices.into_iter().map(str::trim) {
        if !line.is_empty() && !lines.contains(&line) {
            lines.push(line);
        }
    }
    if !lines.is_empty() {
        LauncherContent::Status(lines.join("\n"))
    } else if !host_status.trim().is_empty() {
        LauncherContent::Status(host_status.trim().to_owned())
    } else if content_pending {
        LauncherContent::Waiting
    } else {
        LauncherContent::Bare
    }
}

fn heading_height(first: bool) -> f32 {
    if first { 22.0 } else { 32.0 }
}

fn result_band_height(tiles: bool, role: OverlayRowRole, first: bool, grid: bool) -> f32 {
    if tiles {
        return gpui_grid::TILE_HEIGHT;
    }
    match role {
        OverlayRowRole::Header | OverlayRowRole::Status => heading_height(first),
        OverlayRowRole::Calculator if grid => ResultRowLayout::GridCalculator.height(),
        _ => ResultRowLayout::SearchList.height(),
    }
}

// Immediately mirror a validated change. Waiting for the next 16 ms poll
// paints the wrong row for one frame and rebuilds every row's artwork.
fn reflect_highlight(key: &mut RowsKey, rows: &mut [RowView], index: usize) -> bool {
    if key.selected == index || index >= rows.len() {
        return false;
    }
    if let Some(old) = rows.get_mut(key.selected) {
        old.selected = false;
    }
    rows[index].selected = true;
    key.selected = index;
    true
}

struct ResultsLayout {
    columns: usize,
    indices: Vec<usize>,
    bands: Vec<Band>,
}

fn is_grid_tile(role: OverlayRowRole, kind: &str) -> bool {
    selectable(role)
        && (kind == "app"
            || matches!(
                role,
                OverlayRowRole::QuickLaunch | OverlayRowRole::ShowAllApps
            ))
}

fn grid_class(row: &RowView) -> (bool, bool) {
    (is_grid_tile(row.role, &row.kind), selectable(row.role))
}

/// Only one secondary surface can own the input and requested client height.
enum SecondarySurface {
    Power(PowerSnapshot),
    Notes,
    Media,
    Clipboard,
}

struct PanelSpike {
    theme: Theme,
    background: crate::config::PanelBackground,
    base_mode: ThemeMode,
    material_face: launcher_surface::Face,
    acrylic_live: bool,
    ink_transition: super::gpui_theme::InkTransition,
    surface: Surface,
    policy_revision: usize,
    comparison_theme: Option<ThemeMode>,
    notes: release_notes::Page,
    power_snapshot: Option<PowerSnapshot>,
    power_focus: gpui::FocusHandle,
    power_choice: usize,
    power_keyboard: bool,
    power_animate: bool,
    restore_power_focus: bool,
    media: media_view::MediaPage,
    clipboard: clipboard_view::Page,
    search: Entity<SearchInput>,
    result_menu: Option<result_menu::ResultMenu>,
    consumed_surface_key: Option<&'static str>,
    state: Arc<SharedState>,
    icon_cache: Arc<IconCache>,
    icons: HashMap<String, CachedIcon>,
    /// Last `IconCache::removal_epoch` seen; a change means the cache let
    /// icons go and `icons` must follow.
    icon_epoch: u64,
    icon_loads: IconLoads,
    /// Cold paths still need background loads; a warm unchanged list needs no scan.
    artwork_pending: bool,
    /// Clipboard thumbnails by `Thumbnail::key`, for the rows on screen.
    thumbnails: HashMap<String, CachedThumbnail>,
    rows: Vec<RowView>,
    rows_key: Option<RowsKey>,
    query: Arc<str>,
    status_text: String,
    content_pending: bool,
    typing_since: Option<Instant>,
    rows_revision: u64,
    row_element_scope: SharedString,
    host_visible: bool,
    synced_once: bool,
    events: Sender<OverlayEvent>,
    results_scroll: ListState,
    results_bar: Entity<ResultsScrollbar>,
    results_layout: Option<ResultsLayout>,
    results_repack: bool,
    grid_view: bool,
    app_library: Option<super::model::AppPage>,
    bento_view: bool,
    active_tab: Tab,
    compact: bool,
    pins: Vec<QuickLaunchItem>,
    pending_pins: HashMap<usize, PendingPin>,
    pin_show_id: u64,
    pin_selection: Option<usize>,
    first_pin: usize,
    last_pointer: Option<Point<Pixels>>,
    pointer_active: bool,
    probe_on_render: bool,
    pointer_probe: Option<PointerProbe>,
}

impl PanelSpike {
    fn reveal_face_pending(&self) -> bool {
        self.background == crate::config::PanelBackground::Glass
            && self.material_face == launcher_surface::Face::Solid
            && owned_window::waiting_for_optics()
            && super::refraction::launcher::ink().is_none()
    }

    fn panel_root(&self) -> gpui::Div {
        // A live lens owns the body and its antialiased edge on the lower
        // tree; every other face paints its own fill and 1px stroke.
        let root = owned_window::panel(self.theme, self.material_face == launcher_surface::Face::Lens);
        // While the first live lens frame and its scene-voted ink are still
        // pending, paint nothing: icons are images and would otherwise float
        // over the desktop before the glass sheet arrives.
        if self.reveal_face_pending() || !owned_window::is_active() {
            root.opacity(0.)
        } else {
            // Optical/Acrylic body is on the lower tree. Solid has no
            // lower body, so let its rounded GPUI face remain visible.
            root.opacity(owned_window::reveal_ink_opacity())
        }
    }

    fn new(
        theme: Theme,
        comparison_theme: Option<ThemeMode>,
        search: Entity<SearchInput>,
        state: Arc<SharedState>,
        icon_cache: Arc<IconCache>,
        events: Sender<OverlayEvent>,
        tick: MirrorTick,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|panel, cx| {
            for (_, icon) in panel.icons.drain() {
                icon.release(cx);
            }
        })
        .detach();
        // Keep the visible bridge frame-paced. Native transitions wake it
        // immediately; hidden housekeeping need not wake at 60 Hz.
        let changes = state.lock().unwrap_or_else(|e| e.into_inner()).observe();
        cx.spawn(async move |this, cx| {
            while let Some(step) = tick
                .wait(cx.background_executor().timer(tick.interval()))
                .await
            {
                if this.update(cx, |this, cx| {
                    if step.needs_state(&changes)
                        || (only_mode() && this.host_visible && !owned_window::is_active())
                    {
                        this.sync_host(cx);
                    }
                    this.maintain_frame(cx);
                }).is_err() {
                    break;
                }
            }
        })
        .detach();
        let results_scroll = ListState::new(0, ListAlignment::Top, px(144.0));
        let results_bar = cx.new(|_| ResultsScrollbar::new(results_scroll.clone()));
        cx.observe(&results_bar, |_, _, cx| cx.notify()).detach();
        Self {
            theme,
            background: crate::config::PanelBackground::Black,
            base_mode: theme.mode,
            material_face: launcher_surface::Face::Solid,
            acrylic_live: false,
            ink_transition: Default::default(),
            surface: Surface::default(),
            policy_revision: super::gpui_acrylic::revision(),
            notes: Default::default(),
            power_snapshot: None,
            power_focus: cx.focus_handle(),
            power_choice: 0,
            power_keyboard: false,
            power_animate: false,
            restore_power_focus: false,
            comparison_theme,
            media: Default::default(),
            clipboard: clipboard_view::Page::new(cx),
            search,
            state,
            icon_epoch: icon_cache.removal_epoch(),
            icon_cache,
            icons: HashMap::new(),
            icon_loads: IconLoads::default(),
            artwork_pending: true,
            thumbnails: HashMap::new(),
            rows: Vec::new(),
            rows_key: None,
            query: Arc::from(""),
            status_text: String::new(),
            content_pending: false,
            typing_since: None,
            rows_revision: 0,
            row_element_scope: "gpui-result-0".into(),
            host_visible: false,
            synced_once: false,
            result_menu: None,
            consumed_surface_key: None,
            events,
            results_scroll,
            results_bar,
            results_layout: None,
            results_repack: false,
            grid_view: false,
            app_library: None,
            bento_view: false,
            active_tab: Tab::All,
            compact: false,
            pins: Vec::new(),
            pending_pins: HashMap::new(),
            pin_show_id: 0,
            pin_selection: None,
            first_pin: 0,
            last_pointer: None,
            pointer_active: false,
            probe_on_render: false,
            pointer_probe: None,
        }
    }

    fn sync_host(&mut self, cx: &mut Context<Self>) {
        // The runtime clears text/rows as soon as logical dismissal begins.
        // Keep the last rendered view during a short, noninteractive exit,
        // never read an unrelated successor's data into that old geometry.
        if only_mode() && owned_window::is_active() {
            let (hidden_or_new, material_changed) = self.state.lock().map(|s| (
                !s.visible || s.show_id != self.pin_show_id,
                s.panel_background != self.background
                    || ThemeMode::for_panel(s.panel_background, s.theme, self.comparison_theme) != self.base_mode,
            )).unwrap_or((true, true));
            if owned_window::is_closing() {
                if material_changed { owned_window::cancel_close(); }
                return;
            }
            if hidden_or_new { return; }
        }
        let (
            notes_change,
            power_snapshot,
            rows_key,
            row_snapshot,
            background,
            query,
            completion,
            placeholder_hint,
            status_change,
            content_pending,
            compact_view,
            pins,
            visible,
            show_id,
            grid_view,
            app_library,
            bento_view,
            mode,
        ) = {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let compact_view = state.compact_view
                && state.app_library.is_none()
                && !state.bento_view
                && !state.rows.iter().any(|row| selectable(row.role));
            let show_pins = state.compact_view && state.app_library.is_none()
                && !state.bento_view && state.visible;
            let items = if show_pins {
                state.quick_launch_items.as_slice()
            } else {
                &[]
            };
            // Polling an unchanged launcher must not clone its pins.
            let pins = compact_pins(items)
                .ne(self.pins.iter())
                .then(|| compact_pins(items).cloned().collect());
            let rows_key = RowsKey::from_state(&state);
            // Idle ticks reuse the row views, including normalized pin keys.
            let row_snapshot = (Some(rows_key) != self.rows_key).then(|| row_views(&state));
            (
                self.notes_change(&state),
                only_mode().then(|| state.power_snapshot()).flatten(),
                rows_key,
                row_snapshot,
                state.panel_background,
                state.query.clone(),
                state.completion().map(str::to_owned),
                state.placeholder_hint.clone(),
                (state.status_text != self.status_text).then(|| state.status_text.clone()),
                state.content_pending,
                compact_view,
                pins,
                state.visible,
                state.show_id,
                state.search_grid_view(),
                state.app_library,
                state.bento_view,
                ThemeMode::for_panel(state.panel_background, state.theme, self.comparison_theme),
            )
        };
        if !visible || show_id != self.pin_show_id
            || rows_key.revision != self.rows_revision || query != self.query.as_ref()
        {
            self.pending_pins.clear();
        }
        self.pin_show_id = show_id;
        self.host_visible = visible;
        if self.background != background {
            self.background = background;
            // Changing Black to dark Acrylic need not change the ink or rows.
            cx.notify();
        }
        self.sync_power(visible, power_snapshot, cx);
        self.sync_notes(visible, notes_change, cx);
        self.sync_material_owner();
        if self.notes_open() && query != self.query.as_ref() {
            self.close_notes(cx);
        }
        self.apply_palette(mode, cx);
        let presentation_changed =
            status_change.is_some() || content_pending != self.content_pending;
        if let Some(status) = status_change {
            self.status_text = status;
        }
        if visible && content_pending && !query.is_empty() {
            self.typing_since.get_or_insert_with(Instant::now);
        } else {
            self.typing_since = None;
        }
        self.content_pending = content_pending;
        let rows_revision = rows_key.revision;
        self.rows_key = Some(rows_key);
        let rows_changed = row_snapshot.as_ref().is_some_and(|rows| *rows != self.rows);
        let count_changed = row_snapshot
            .as_ref()
            .is_some_and(|rows| rows.len() != self.rows.len());
        if let Some(rows) = row_snapshot {
            self.results_repack |= count_changed
                || rows
                    .iter()
                    .zip(&self.rows)
                    .any(|(next, old)| {
                        grid_class(next) != grid_class(old)
                            || (next.role == OverlayRowRole::Calculator)
                                != (old.role == OverlayRowRole::Calculator)
                    });
            self.rows = rows;
        }
        // Notes may be layered above history. Preserve its session so closing
        // that local view can return to history without a new host snapshot.
        self.sync_clipboard(
            visible && bento_view,
            show_id,
            rows_revision,
            cx,
        );
        let pins_changed = pins.is_some();
        if let Some(pins) = pins {
            self.pins = pins;
        }
        if pins_changed || !visible || !query.is_empty() {
            self.pin_selection = None;
        }
        if !visible {
            if self.results_bar.read(cx).is_active() {
                self.results_bar.update(cx, |bar, _| bar.reset());
            }
            self.first_pin = 0;
            self.last_pointer = None;
            self.pointer_active = false;
            self.probe_on_render = false;
        }
        self.artwork_pending |= rows_changed || pins_changed || bento_view != self.bento_view;
        // Thumbnail identity belongs to the row snapshot, not to a frame.
        if rows_changed {
            let rows = std::mem::take(&mut self.rows);
            self.sync_thumbnails(&rows, cx);
            self.rows = rows;
        }
        if !self.synced_once {
            self.synced_once = true;
            // Search text can contain credentials or private paths.
            // Log only counters, never the input or pasted text.
            crate::logging::info(&format!(
                "[gpui] first host sync: {} rows",
                self.rows.len()
            ));
        }
        if query != self.query.as_ref() {
            owned_window::finish_reveal();
        }
        let placeholder = placeholder_hint.unwrap_or_else(|| "Type to search".to_string());
        // Edits are already recorded in the shared snapshot on
        // the GPUI thread. Read it back directly, including host
        // resets or suggestions that arrive before the next tick.
        self.search.update(cx, |input, cx| {
            input.sync_host_content(&query, completion, visible, cx);
            input.set_boxed(false, cx);
            input.set_literal_query(app_library.is_some(), cx);
            input.set_placeholder(placeholder.into(), cx);
        });
        if rows_changed
            || presentation_changed
            || query != self.query.as_ref()
            || rows_revision != self.rows_revision
            || compact_view != self.compact
            || grid_view != self.grid_view
            || app_library != self.app_library
            || bento_view != self.bento_view
            || pins_changed
        {
            let query_changed = query != self.query.as_ref();
            if self.rows_revision != rows_revision {
                self.rows_revision = rows_revision;
                self.probe_on_render = visible && self.pointer_active;
                // GPUI stores a pending mouse-down by element id.
                // A replacement row must not inherit that press.
                self.row_element_scope = format!("gpui-result-{rows_revision}").into();
            }
            self.query = query.into();
            self.compact = compact_view;
            self.grid_view = grid_view;
            self.bento_view = bento_view;
            if count_changed {
                crate::logging::info(&format!(
                    "[gpui] rows synced from host: {}",
                    self.rows.len()
                ));
            }
            if query_changed || self.app_library != app_library {
                self.app_library = app_library;
                self.results_bar.update(cx, |bar, _| bar.cancel_scroll());
                self.results_scroll.scroll_to(ListOffset::default());
            }
            cx.notify();
        }
    }

    // These sources can change without any ShimState write. Preserve their
    // original cadence without polling/cloning host text, pins or rows.
    fn maintain_frame(&mut self, cx: &mut Context<Self>) {
        if owned_window::is_closing() { return; }
        if !self.pending_pins.is_empty() {
            let old_len = self.pending_pins.len();
            let now = Instant::now();
            let rows = &self.rows;
            self.pending_pins.retain(|index, pending| {
                rows.get(*index)
                    .and_then(|row| row.pin.as_ref())
                    .is_some_and(|actual| pending.keep(actual, now))
            });
            if self.pending_pins.len() != old_len {
                cx.notify();
            }
        }
        // A posted placement can switch frame ownership without changing size.
        let revision = super::gpui_acrylic::revision();
        if owned_window::edge_changed() || self.policy_revision != revision {
            self.policy_revision = revision;
            self.refresh_palette_from_host(cx);
            cx.notify();
        }
        if self.notes_open() && self.search.read(cx).is_composing() {
            self.close_notes(cx);
        }
        self.sync_media(self.host_visible && !self.bento_view && !self.power_open(), cx);
        let epoch = self.icon_cache.removal_epoch();
        if !self.artwork_pending && epoch == self.icon_epoch {
            return;
        }
        // Move the allocations out briefly instead of copying the row/pin metadata.
        let pins = std::mem::take(&mut self.pins);
        let rows = std::mem::take(&mut self.rows);
        let changed = self.sync_icons(&rows, &pins, epoch, cx);
        self.rows = rows;
        self.pins = pins;
        if changed {
            cx.notify();
        }
    }

    fn apply_palette(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.apply_foreground(mode, cx);
    }

    fn apply_foreground(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.base_mode = mode;
        let ink = super::refraction::launcher::face().live;
        let optical_pending = ink.is_none()
            && self.background == crate::config::PanelBackground::Glass
            && owned_window::waiting_for_optics();
        let mut next = launcher_surface::optical_appearance(
            launcher_surface::appearance(
                Theme::for_mode(mode), self.acrylic_live, optical_pending,
            ),
            ink,
        );
        self.ink_transition
            .sample(&mut next, ink.is_some(), std::time::Instant::now());
        let face = launcher_surface::face(self.acrylic_live, ink.is_some());
        if self.material_face != face || self.theme.mode != next.mode
            || self.theme.text != next.text || self.theme.panel_surface != next.panel_surface
            || self.theme.border != next.border
        {
            if self.material_face != face && self.background == crate::config::PanelBackground::Glass {
                crate::logging::info(&format!(
                    "[gpui] Launcher material=glass face={}",
                    face.name()
                ));
            }
            self.material_face = face;
            self.theme = next;
            // Retheme the existing input, preserving selection, caret and IME.
            self.search
                .update(cx, |input, cx| input.set_theme(self.theme, cx));
            cx.notify();
        }
    }

    fn sync_material_owner(&self) {
        use crate::config::PanelBackground;
        if only_mode() {
            // Only a GPUI draw, not a geometry message, may enable a lens
            // after our clipped Acrylic target has been released.
            let permit = self.background == PanelBackground::Glass
                && !self.surface.has_layer() && owned_window::optics_requested();
            owned_window::request_material(self.background, permit);
        }
    }

    fn refresh_palette_from_host(&mut self, cx: &mut Context<Self>) {
        let mode = {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            ThemeMode::for_panel(state.panel_background, state.theme, self.comparison_theme)
        };
        self.apply_palette(mode, cx);
    }

    /// Keep `icons` in step with the shared cache: drop what it let go, take
    /// warm entries from memory, and send the rest to a background load. The
    /// foreground never touches the disk or the shell (CIQ-360).
    fn sync_icons(
        &mut self,
        rows: &[RowView],
        pins: &[QuickLaunchItem],
        epoch: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        if epoch != self.icon_epoch {
            self.icon_epoch = epoch;
            let cache = self.icon_cache.clone();
            let dropped = prune_icons(&mut self.icons, |path| cache.peek_png_pair(path));
            changed |= !dropped.is_empty();
            for icon in dropped {
                icon.release(cx);
            }
        }
        let mut cold = Vec::new();
        for path in rows
            .iter()
            .filter(|row| self.bento_view || row.artwork.reads_path())
            .map(|row| &row.icon_path)
            .chain(pins.iter().map(|pin| &pin.icon_path))
        {
            if path.is_empty() || self.icons.contains_key(path) {
                continue;
            }
            match self.icon_cache.png_pair_cached(path) {
                Some((bytes, light)) => {
                    self.icons.insert(
                        path.clone(),
                        CachedIcon::new(&bytes, light.as_ref()),
                    );
                    changed = true;
                }
                None => cold.push(path.as_str()),
            }
        }
        self.artwork_pending = !cold.is_empty();
        let batch = self.icon_loads.plan(cold, Instant::now());
        if batch.is_empty() {
            return changed;
        }
        let cache = self.icon_cache.clone();
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let loaded = cx
                .background_executor()
                .spawn(async move { cache.load_batch_pairs_off_thread(&batch) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let requested = loaded.len();
                let mut added = 0;
                let mut misses = Vec::new();
                for (path, pair) in loaded {
                    let Some((bytes, light)) = pair else {
                        misses.push(path);
                        continue;
                    };
                    // A cache clear or replacement can make a completed load stale.
                    let fresh = this
                        .icon_cache
                        .peek_png_pair(&path)
                        .is_some_and(|(dark, current_light)| {
                            Arc::ptr_eq(&bytes, &dark)
                                && match (&light, current_light) {
                                    (Some(a), Some(b)) => Arc::ptr_eq(a, &b),
                                    (None, None) => true,
                                    _ => false,
                                }
                        });
                    if !fresh
                        || this
                            .icons
                            .get(&path)
                            .is_some_and(|icon| icon.matches(&bytes, light.as_ref()))
                    {
                        continue;
                    }
                    if let Some(old) = this
                        .icons
                        .insert(path, CachedIcon::new(&bytes, light.as_ref()))
                    {
                        old.release(cx);
                    }
                    added += 1;
                }
                this.icon_loads
                    .finish(misses.iter().map(String::as_str), Instant::now());
                crate::logging::info(&format!(
                    "[gpui] icon preload: {added} of {requested} applied in {:?}",
                    started.elapsed()
                ));
                if added > 0 || !misses.is_empty() {
                    cx.notify();
                }
            });
        })
        .detach();
        changed
    }

    /// Clipboard thumbnails go to GPUI as images built from the row's PNG
    /// bytes; only the rows on screen keep one.
    fn sync_thumbnails(&mut self, rows: &[RowView], cx: &mut Context<Self>) {
        let wanted: HashSet<&str> = rows
            .iter()
            .filter_map(|row| row.thumbnail.as_ref().map(|thumb| thumb.key.as_str()))
            .collect();
        let stale: Vec<String> = self
            .thumbnails
            .keys()
            .filter(|key| !wanted.contains(key.as_str()))
            .cloned()
            .collect();
        for key in stale {
            if let Some(thumbnail) = self.thumbnails.remove(&key) {
                thumbnail.image.remove_asset(cx);
            }
        }
        for thumb in rows.iter().filter_map(|row| row.thumbnail.as_ref()) {
            if self
                .thumbnails
                .get(&thumb.key)
                .is_some_and(|cached| &cached.source == thumb)
            {
                continue;
            }
            let image = Arc::new(gpui::Image::from_bytes(
                ImageFormat::Png,
                thumb.png.to_vec(),
            ));
            if let Some(old) = self.thumbnails.insert(
                thumb.key.clone(),
                CachedThumbnail {
                    source: thumb.clone(),
                    image,
                },
            ) {
                old.image.remove_asset(cx);
            }
        }
    }

    fn choose_result(&mut self, index: usize, reveal: bool, cx: &mut Context<Self>) {
        let changed =
            self.state.lock().ok().and_then(|mut state| {
                state.highlight_gpui_row(self.rows_revision, index, &self.query)
            });
        let Some(changed) = changed else { return };
        let mirrored = self.rows_key.as_mut().is_some_and(|key| {
            reflect_highlight(key, &mut self.rows, index)
        });
        if reveal {
            if self.bento_view {
                self.clipboard.reveal(index, cx);
            } else {
                let band = self.results_layout.as_ref().and_then(|layout| {
                    let slot = layout.indices.binary_search(&index).ok()?;
                    gpui_grid::locate(&layout.bands, slot)
                });
                if let Some(band) = band {
                    self.reveal_result_band(band, cx);
                }
            }
        }
        if changed || mirrored || reveal {
            cx.notify();
        }
    }

    fn move_selection(&mut self, command: ResultsKey, cx: &mut Context<Self>) {
        let next = if let ResultsKey::Grid(direction) = command {
            self.results_layout.as_ref().and_then(|layout| {
                let current = layout.indices.binary_search(&self.selected_index()).ok();
                gpui_grid::step(&layout.bands, current, direction).map(|slot| layout.indices[slot])
            })
        } else {
            let indices: Vec<_> = self
                .visible_indices()
                .into_iter()
                .filter(|&index| selectable(self.rows[index].role))
                .collect();
            match command {
                ResultsKey::Step(delta) => {
                    step_selection(&indices, Some(self.selected_index()), delta)
                }
                ResultsKey::First => indices.first().copied(),
                ResultsKey::Last => indices.last().copied(),
                ResultsKey::Grid(_) => None,
            }
        };
        if let Some(index) = next {
            self.choose_result(index, true, cx);
        }
    }

    fn reveal_result_band(&mut self, band: usize, cx: &mut Context<Self>) {
        self.results_bar.update(cx, |bar, cx| bar.reveal_band(band, Instant::now(), cx));
    }

    fn selected_index(&self) -> usize {
        self.state.lock().map(|state| state.selected).unwrap_or(0)
    }

    fn set_selected(&self, index: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.selected = index;
        }
    }

    /// Same rule as the page's `tabMatches`: headers only in All, status lines
    /// always, otherwise filter by row kind and the Quick Launch roles.
    fn tab_matches(&self, row: &RowView) -> bool {
        self.bento_view || tab_matches_row(self.active_tab, row.role, &row.kind)
    }

    fn visible_indices(&self) -> Vec<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| self.tab_matches(row))
            .map(|(index, _)| index)
            .collect()
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if tab == self.active_tab {
            return;
        }
        self.active_tab = tab;
        self.pointer_active = false;
        let visible = self.visible_indices();
        let selected = self.selected_index();
        if !visible.contains(&selected) || !selectable(self.rows[selected].role) {
            if let Some(position) = visible.iter().position(|&i| selectable(self.rows[i].role)) {
                self.set_selected(visible[position]);
            }
        }
        cx.notify();
    }

    fn compact_idle(&self) -> bool {
        self.compact
            && self.query.is_empty()
            && self.status_text.trim().is_empty()
            && !self
                .rows
                .iter()
                .any(|row| row.role == OverlayRowRole::Status && !row.title.trim().is_empty())
    }

    /// DIPs for the surface being drawn. Dedicated views can override this
    /// one value; monitor anchoring, clipping, focus and hide remain shared.
    fn owned_height_dip(&self, content: &LauncherContent, visible: &[usize], width: f32) -> f64 {
        use owned_geometry::{BandHeight, SEARCH, grid_height, list_height, status_height};
        if self.app_library.is_some() {
            // The catalog arrives asynchronously. Give the dedicated grid its
            // final viewport even when the first frame has only a notice.
            return owned_geometry::app_library_height();
        }
        match content {
            LauncherContent::Bare | LauncherContent::Waiting if !self.bento_view => SEARCH,
            LauncherContent::Status(text) => status_height(text.lines().count()),
            LauncherContent::Filtered if self.grid_view => owned_geometry::filtered_grid_height(),
            _ if !self.grid_view => list_height(),
            _ => {
                let cols = gpui_grid::columns(width - 2. * gpui_grid::SIDE_INSET);
                grid_height(
                    cols,
                    f64::from(gpui_grid::TILE_HEIGHT),
                    visible.iter().enumerate().map(|(slot, &i)| {
                        let row = &self.rows[i];
                        if is_grid_tile(row.role, &row.kind) {
                            BandHeight::Tile
                        } else {
                            // The scrollbar and native window must agree on the
                            // height of the same virtual result band.
                            BandHeight::Full(f64::from(result_band_height(
                                false,
                                row.role,
                                slot == 0,
                                true,
                            )))
                        }
                    }),
                )
            }
        }
    }

    fn content_for(&self, visible: &[usize]) -> LauncherContent {
        launcher_content(
            self.rows.iter().any(|row| selectable(row.role)),
            visible
                .iter()
                .any(|&index| selectable(self.rows[index].role)),
            self.rows
                .iter()
                .filter(|row| row.role == OverlayRowRole::Status)
                .map(|row| row.title.as_str()),
            &self.status_text,
            self.content_pending,
        )
    }

    fn secondary_surface(&self) -> Option<(SecondarySurface, f64)> {
        if let Some(snapshot) = self.power_snapshot
            && let Some(height) = snapshot.page.height()
        {
            Some((SecondarySurface::Power(snapshot), height))
        } else if let Some(height) = self.notes_height_dip() {
            Some((SecondarySurface::Notes, height))
        } else if let Some(height) = self.clipboard.height() {
            Some((SecondarySurface::Clipboard, height))
        } else {
            self.media_height_dip().map(|height| (SecondarySurface::Media, height))
        }
    }

    fn prepare_show(&mut self, cx: &mut Context<Self>) {
        // Use the real window show transition, not a polling edge. A fast
        // hide/reopen can occur entirely between two mirror ticks.
        self.close_notes(cx);
        self.media.close();
        self.reset_clipboard(cx);
        self.power_snapshot = None;
        self.power_keyboard = false;
        self.restore_power_focus = false;
        self.consumed_surface_key = None;
        self.active_tab = Tab::All;
        self.results_bar.update(cx, |bar, _| bar.prepare_show());
        self.results_scroll.scroll_to(ListOffset::default());
        self.pin_selection = None;
        self.first_pin = 0;
        self.last_pointer = None;
        self.pointer_active = false;
        self.probe_on_render = false;
        self.pointer_probe = None;
        self.result_menu = None;
        self.refresh_palette_from_host(cx);
        cx.notify();
    }

    fn submit_row(&self, index: usize, rows_revision: u64, query: Arc<str>) {
        if rows_revision != self.rows_revision || query != self.query {
            return;
        }
        let _ = self.events.send(OverlayEvent::SubmitGpui {
            rows_revision,
            row_index: index,
            query,
        });
    }

    fn launch_pin(&self, path: &str) {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.visible
            && state.compact_view
            && state.app_library.is_none()
            && !state.bento_view
            && state
                .quick_launch_items
                .iter()
                .any(|pin| pin.is_pinned && pin.path == path)
        {
            let _ = self
                .events
                .send(OverlayEvent::LaunchQuickLaunch(path.to_owned()));
        }
    }

    fn capture_result_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Escape can reverse an opening sheet from its visible extent.
        // Settling here first would flash a full-sized Launcher on dismissal.
        if event.keystroke.key.as_str() != "escape" {
            owned_window::finish_reveal();
        }
        if self.handle_result_menu_key(event, window, cx) { return; }
        if self.search.read(cx).is_composing()
            || self.compact_idle()
            || self.search.read(cx).content().as_ref() != self.query.as_ref()
        {
            return;
        }
        let key = &event.keystroke;
        if self.app_library.is_some() && !key.modifiers.modified()
            && matches!(key.key.as_str(), "pageup" | "pagedown")
        {
            self.change_app_page(self.rows_revision, key.key == "pagedown");
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let Some(command) = results_capture_key(key.key.as_str(), key.modifiers, self.grid_view)
        else {
            return;
        };
        // In the absence of an actionable list, let the input handle its
        // caret keys instead of intercepting them for stale/empty results.
        if !self
            .rows
            .iter()
            .any(|r| selectable(r.role) && self.tab_matches(r))
            || !self
                .state
                .lock()
                .is_ok_and(|s| s.gpui_snapshot_is_current(self.rows_revision, &self.query))
        {
            return;
        }
        self.pointer_active = false;
        self.move_selection(command, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    fn remember_pointer(&mut self, event: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        if event.pressed_button.is_none() && self.last_pointer != Some(event.position) {
            self.last_pointer = Some(event.position);
            self.pointer_active = true;
        }
    }

    fn highlight_on_pointer_move(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static {
        let revision = self.rows_revision;
        let query = self.query.clone();
        cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.pressed_button.is_none()
                && this.last_pointer != Some(event.position)
                && this.rows_revision == revision
                && this.query == query
                && this
                    .rows
                    .get(index)
                    .is_some_and(|row| selectable(row.role) && this.tab_matches(row))
            {
                this.choose_result(index, false, cx);
            }
        })
    }

    fn prepare_pointer_probe(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.probe_on_render) || !self.pointer_active {
            return;
        }
        let Some(position) = self.last_pointer else {
            return;
        };
        let probe = PointerProbe {
            position,
            target: Rc::new(Cell::new(None)),
        };
        self.pointer_probe = Some(probe.clone());
        let view = cx.entity().downgrade();
        let revision = self.rows_revision;
        let tab = self.active_tab;
        // After the new list has painted, map the stationary pointer to its
        // new row, never to the old numeric index. Keyboard owns the highlight
        // until the pointer actually moves again.
        window.on_next_frame(move |window, cx| {
            let _ = view.update(cx, |this, cx| {
                if !this
                    .pointer_probe
                    .as_ref()
                    .is_some_and(|active| Rc::ptr_eq(&active.target, &probe.target))
                {
                    return;
                }
                this.pointer_probe = None;
                if this.pointer_active
                    && this.last_pointer == Some(position)
                    && window.mouse_position() == position
                    && this.rows_revision == revision
                    && this.active_tab == tab
                    && let Some(index) = probe.target.get()
                {
                    this.choose_result(index, false, cx);
                }
            });
        });
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.power_shortcut(event, window, cx) || self.search.read(cx).is_composing() {
            return;
        }
        if event.keystroke.key == "tab"
            && !event.keystroke.modifiers.modified()
            && !event.is_held
            && !self.bento_view
            && self.app_library.is_none()
            && self.open_media(cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "up" | "down" => {
                self.pointer_active = false;
                let delta = if event.keystroke.key == "up" { -1 } else { 1 };
                if self.compact_idle() && self.search.read(cx).content().is_empty() {
                    let current = self.pin_selection.filter(|&index| index < self.pins.len());
                    self.pin_selection = if self.pins.is_empty() {
                        None
                    } else if let Some(current) = current {
                        Some((current as i32 + delta).clamp(0, self.pins.len() as i32 - 1) as usize)
                    } else {
                        Some(if delta < 0 { self.pins.len() - 1 } else { 0 })
                    };
                    if let Some(index) = self.pin_selection {
                        let count = self.pins.len();
                        let capacity =
                            pin_page_size(f32::from(window.viewport_size().width), count);
                        self.first_pin = reveal_pin(capacity, count, self.first_pin, index);
                    }
                    cx.notify();
                } else if !self.grid_view {
                    if self.search.read(cx).content().as_ref() == self.query.as_ref() {
                        self.move_selection(ResultsKey::Step(delta), cx);
                    }
                }
                cx.stop_propagation();
            }
            "enter" => {
                // Don't open the host's default row during the single frame
                // in which a stationary pointer is being mapped to new rows.
                if self.pointer_active && (self.probe_on_render || self.pointer_probe.is_some()) {
                    cx.stop_propagation();
                    return;
                }
                if self.compact_idle() {
                    // An edit can reach the input before the host snapshot.
                    // Don't launch an idle pin while the first query is pending.
                    if self.search.read(cx).content().is_empty() {
                        if let Some(pin) = self.pin_selection.and_then(|index| self.pins.get(index))
                        {
                            self.launch_pin(&pin.path);
                        }
                    }
                } else if self.search.read(cx).content().as_ref() == self.query.as_ref() {
                    let visible = self.visible_indices();
                    let current = self.selected_index();
                    if let Some(index) = visible
                        .into_iter()
                        .filter(|&i| selectable(self.rows[i].role))
                        .min_by_key(|&i| (i != current, i))
                    {
                        self.submit_row(index, self.rows_revision, self.query.clone());
                    }
                }
                cx.stop_propagation();
            }
            "escape" => {
                self.pin_selection = None;
                self.search.update(cx, |input, cx| input.clear(cx));
                let _ = self.events.send(OverlayEvent::Escape);
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn render_pin(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let pin = &self.pins[index];
        let path = pin.path.clone();
        let icon = self.result_artwork(
            Artwork::for_row(OverlayRowRole::QuickLaunch, &pin.kind, &pin.path, ""),
            &pin.icon_path,
            &pin.kind,
            ArtworkSlot::CompactPin,
        );
        div()
            .id(("compact-pin", index))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(PIN_SIZE))
            .rounded(theme.r_md)
            .text_color(theme.text)
            .cursor_pointer()
            .bg(if self.pin_selection == Some(index) {
                theme.sel
            } else {
                gpui::rgba(0)
            })
            .hover(move |style| style.bg(theme.sel))
            .active(move |style| style.bg(theme.pressed))
            .tooltip(tooltip(theme, pin.title.clone()))
            .child(icon)
            .on_click(
                cx.listener(move |this, _: &gpui::ClickEvent, _window, _cx| {
                    this.launch_pin(&path);
                }),
            )
            .into_any_element()
    }

    fn render_pin_nav(
        &self,
        forward: bool,
        target: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        div()
            .id(if forward {
                "compact-pins-next"
            } else {
                "compact-pins-prev"
            })
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .w(px(PIN_NAV_WIDTH))
            .h(px(PIN_SIZE))
            .rounded(theme.r_sm)
            .text_color(theme.text_dim)
            .when_some(target, |element, index| {
                element
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .child(glyph(
                        if forward {
                            "pin-next.svg"
                        } else {
                            "pin-prev.svg"
                        },
                        14.0,
                        theme.text_faint,
                    ))
                    .tooltip(tooltip(
                        theme,
                        if forward {
                            "More pinned apps"
                        } else {
                            "Previous pinned apps"
                        },
                    ))
                    .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                        this.first_pin = index;
                        this.pin_selection = None;
                        window.focus(&this.search.read(cx).focus_handle(cx));
                        cx.notify();
                    }))
            })
            .into_any_element()
    }

    fn render_search_row(
        &mut self,
        expanded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let count = self.pins.len();
        let capacity = pin_page_size(f32::from(window.viewport_size().width), count);
        let page = pin_window(capacity, count, self.first_pin);
        self.first_pin = page.start;
        let step = PIN_NAV_STEP.min(capacity);
        let prev = (page.start > 0).then(|| page.start.saturating_sub(step));
        let next =
            (page.end < count).then(|| (page.start + step).min(count.saturating_sub(capacity)));
        // Both states center the same controls between the
        // panel's two border pixels. The expanded divider is outside that
        // row, so a first keystroke cannot move the icon, text or caret.
        let controls = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(SEARCH_HEIGHT - 2.0))
            .px(px(20.0))
            .gap(px(14.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .child(self.search.clone()),
            )
            .when_some(self.power_snapshot, |bar, snapshot| bar.child(self.power_button(snapshot, cx)))
            .when(self.notes_offered(), |bar| bar.child(self.render_notes_pill(cx)))
            .when(count > 0, |bar| {
                let overflow = count > capacity;
                bar.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .when(overflow, |strip| {
                            strip.child(self.render_pin_nav(false, prev, cx))
                        })
                        .child(
                            div()
                                .flex()
                                .gap(px(PIN_GAP))
                                .children(page.map(|index| self.render_pin(index, cx))),
                        )
                        .when(overflow, |strip| {
                            strip.child(self.render_pin_nav(true, next, cx))
                        }),
                )
            });
        let indicator = (!expanded)
            .then_some(self.typing_since)
            .flatten()
            .and_then(|since| {
                let motion = self.search.read(cx).allows_motion();
                let ms = since.elapsed().as_secs_f32() * 1000.0;
                if motion && ms < 1100.0 {
                    window.request_animation_frame();
                }
                // Quick searches don't flash a busy hint; slow ones are
                // represented without affecting text or pinned items.
                if motion && ms < 110.0 {
                    return None;
                }
                Some(
                    div().absolute().bottom(px(6.0)).left(px(52.0)).flex().gap(px(3.0))
                        .children((0..3).map(|index| {
                            let opacity = if motion && ms < 1100.0 {
                                let phase = (ms - 110.0) / 180.0 - index as f32 * 0.7;
                                0.30 + 0.45 * phase.cos().max(0.0)
                            } else {
                                0.48
                            };
                            div().size(px(3.0)).rounded_full().bg(theme.text).opacity(opacity)
                        })),
                )
            });
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .child(controls)
            .when_some(indicator, |header, dots| header.child(dots))
            .when(expanded, |header| {
                header.child(div().flex_shrink_0().h(px(1.0)).w_full().bg(theme.divider))
            })
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let mark_color = gpui::Rgba {
            a: 0.1,
            ..theme.text
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .h(px(FOOTER_HEIGHT - 1.0))
            .px(theme.pad_x)
            .border_t_1()
            .border_color(theme.divider)
            .child(glyph("brand.svg", 24.0, mark_color))
            .when(self.status_text == RESULT_PIN_SAVE_FAILED, |footer| {
                footer.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .px(px(8.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(theme.text)
                        .child(RESULT_PIN_SAVE_FAILED),
                )
            })
            .child(
                div().flex().gap(px(2.0)).children(
                    [
                        ("settings.svg", "Settings", None),
                        (
                            "github.svg",
                            "GitHub",
                            Some("https://github.com/haxllo/nex"),
                        ),
                        ("website.svg", "Website", Some("https://nexapp.live")),
                    ]
                    .map(|(icon, label, url)| {
                        div()
                            .id(label)
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(26.0))
                            .rounded(theme.r_sm)
                            .cursor_pointer()
                            .hover(move |button| button.bg(theme.hover_strong))
                            .active(move |button| button.bg(theme.pressed))
                            .child(glyph(icon, 15.0, theme.text_faint))
                            .tooltip(tooltip(theme, label))
                            .on_click(cx.listener(
                                move |this, _: &gpui::ClickEvent, _window, _cx| {
                                    let event = url.map_or(OverlayEvent::OpenSettings, |url| {
                                        OverlayEvent::OpenExternal(url.to_owned())
                                    });
                                    let _ = this.events.send(event);
                                },
                            ))
                    }),
                ),
            )
    }

    fn activate_element(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        let rows_revision = self.rows_revision;
        let query = self.query.clone();
        cx.listener(move |this, _, _, _| this.submit_row(index, rows_revision, query.clone()))
    }

    fn render_pin_control(
        &self,
        index: usize,
        pin: &PinControl,
        tile: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let pending = self.pending_pins.get(&index).filter(|p| p.target == pin.target);
        let pinned = pending.map_or(pin.pinned, |p| p.desired);
        let busy = pending.is_some();
        let selected = self.rows[index].selected;
        let target = pin.target.clone();
        let query = self.query.clone();
        let rows_revision = self.rows_revision;
        let label = if busy {
            "Saving pin change…"
        } else if pinned {
            "Unpin from Quick Launch"
        } else {
            "Pin to Quick Launch"
        };
        div()
            .id("result-pin")
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(22.0))
            .rounded(theme.r_xs)
            .when(tile, |button| button.absolute().top(px(2.0)).right(px(2.0)))
            .block_mouse_except_scroll()
            .cursor_pointer()
            .opacity(if busy {
                0.78
            } else if pinned {
                if selected { 1.0 } else { 0.55 }
            } else {
                0.0
            })
            .group_hover("pin-result", |style| style.opacity(1.0))
            .hover(move |style| style.bg(theme.hover_strong).opacity(1.0))
            .active(move |style| style.bg(theme.pressed).opacity(1.0))
            .tooltip(tooltip(theme, label))
            .child(glyph(
                if pinned {
                    "bookmark-filled.svg"
                } else {
                    "bookmark.svg"
                },
                18.0,
                theme.text_faint,
            ))
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                // The child owns this hit. Don't bubble to the result launch.
                cx.stop_propagation();
                if busy || this.pending_pins.contains_key(&index)
                    || this.rows_revision != rows_revision
                    || this.search.read(cx).content().as_ref() != query.as_ref()
                {
                    return;
                }
                window.focus(&this.search.read(cx).focus_handle(cx));
                let (reply, saved) = crossbeam_channel::bounded(1);
                let desired = !pinned;
                if this.events.send(OverlayEvent::SetGpuiResultPin {
                    rows_revision,
                    row_index: index,
                    query: query.clone(),
                    target: target.clone(),
                    pinned: desired,
                    saved: Some(super::model::PinSaveReply(reply)),
                }).is_ok() {
                    this.pending_pins.insert(index, PendingPin {
                        target: target.clone(),
                        desired,
                        saved,
                        accepted: false,
                        expires: Instant::now() + Duration::from_secs(2),
                    });
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn render_tile(
        &self,
        index: usize,
        width: gpui::Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[index];
        let theme = self.theme;
        let icon = div()
            .size(px(ArtworkSlot::Tile.size()))
            .flex_shrink_0()
            .overflow_hidden()
            .child(self.result_artwork(
                row.artwork,
                &row.icon_path,
                &row.kind,
                ArtworkSlot::Tile,
            ));
        let label_width = (width - px(14.0)).max(px(1.0)); // 6px padding and 1px border per side
        let label = row.title.trim();
        let (first_break, clipped) = {
            let mut font = window.text_style().font();
            font.family = LauncherType::family().into();
            font.weight = gpui::FontWeight::MEDIUM;
            let mut wrapper = cx
                .text_system()
                .line_wrapper(font, px(LauncherType::TILE_SIZE));
            let fragments = [LineFragment::text(label)];
            let mut lines = wrapper.wrap_line(&fragments, label_width);
            (lines.next().map(|boundary| boundary.ix), lines.next().is_some())
        };
        let (first, second) = gpui_grid::tile_title_lines(label, first_break);
        let label_line = |line: &str| {
            div()
                .w(label_width)
                .h(px(LauncherType::TILE_LINE))
                .text_center()
                .truncate()
                .child(SharedString::from(line.to_owned()))
        };
        div()
            .id((self.row_element_scope.clone(), index))
            .when(row.pin.is_some(), |tile| {
                tile.relative().group("pin-result")
            })
            .flex()
            .flex_col()
            .flex_shrink_0()
            .items_center()
            .overflow_hidden()
            .w(width)
            .h(px(gpui_grid::TILE_HEIGHT))
            .pt(px(10.0))
            .px(px(6.0))
            .gap(px(6.0))
            .rounded(theme.r_lg)
            .border_1()
            .border_color(if row.selected {
                theme.sel_border
            } else {
                gpui::rgba(0)
            })
            // A tile uses the same validated selection as its row and Enter.
            .when(row.selected, |element| element.bg(theme.sel))
            .cursor_pointer()
            .when(clipped, |tile| tile.tooltip(tooltip(theme, row.title.clone())))
            .on_mouse_move(self.highlight_on_pointer_move(index, cx))
            .on_mouse_up(gpui::MouseButton::Right, self.result_menu_opener(index, cx))
            .on_click(self.activate_element(index, cx))
            .child(icon)
            .child(
                div()
                    .w_full()
                    .text_center()
                    .text_size(px(LauncherType::TILE_SIZE))
                    .line_height(px(LauncherType::TILE_LINE))
                    .flex()
                    .flex_col()
                    .items_center()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(label_line(first))
                    .when_some(second, |label, line| label.child(label_line(line))),
            )
            .when_some(self.pointer_probe.clone(), |tile, probe| {
                tile.relative().child(pointer_probe_element(index, probe))
            })
            .when_some(row.pin.as_ref(), |tile, pin| {
                tile.child(self.render_pin_control(index, pin, true, cx))
            })
            .into_any_element()
    }

    fn render_results(
        &mut self,
        indices: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content_width = f32::from(window.viewport_size().width) - 2.0 * gpui_grid::SIDE_INSET;
        let grid = self.grid_view;
        // Zero columns identifies list mode. Its bands are all full width,
        // even for consecutive apps, and retain the same window scroll state.
        let columns = if grid {
            gpui_grid::columns(content_width)
        } else {
            0
        };
        let tile_width =
            px((content_width - gpui_grid::SCROLLBAR_GUTTER).max(1.0) / columns.max(1) as f32);
        let reflow = self.results_repack
            || self
                .results_layout
                .as_ref()
                .is_none_or(|layout| layout.columns != columns || layout.indices != indices);
        if reflow {
            let bands = gpui_grid::bands(
                indices.iter().map(|&index| grid_class(&self.rows[index])),
                columns,
            );
            self.results_repack = false;
            self.results_scroll.reset(bands.len());
            self.results_bar.update(cx, |bar, _| {
                let heights = bands.iter().map(|band| {
                    let row = &self.rows[indices[band.slots.start]];
                    result_band_height(band.tiles, row.role, band.slots.start == 0, grid)
                });
                bar.set_bands(heights, if grid { 6.0 } else { 0.0 });
            });
            let selected = self.selected_index();
            if let Ok(slot) = indices.binary_search(&selected)
                && let Some(band) = gpui_grid::locate(&bands, slot)
                && bands[..band].iter().any(|band| band.selectable)
            {
                self.results_scroll.scroll_to(ListOffset {
                    item_ix: band,
                    offset_in_item: px(0.0),
                });
            }
            self.results_layout = Some(ResultsLayout {
                columns,
                indices,
                bands,
            });
        }

        let now = Instant::now();
        if self.results_bar.update(cx, |bar, _| bar.advance_scroll(now)) {
            window.request_animation_frame();
        }
        let reserve_gutter = self.results_bar.read(cx).reserve_gutter(grid);
        let (left, right) = gpui_grid::band_insets(reserve_gutter);
        let results = list(
            self.results_scroll.clone(),
            cx.processor(move |this, band: usize, window, cx| {
                let layout = this
                    .results_layout
                    .as_ref()
                    .expect("results layout built before rendering");
                let band = &layout.bands[band];
                let item = if band.tiles {
                    div()
                        .flex()
                        .w_full()
                        .h(px(gpui_grid::TILE_HEIGHT))
                        .children(
                            layout.indices[band.slots.clone()]
                                .iter()
                                .map(|&index| this.render_tile(index, tile_width, window, cx)),
                        )
                        .into_any_element()
                } else {
                    let index = layout.indices[band.slots.start];
                    let row = &this.rows[index];
                    match row.role {
                        OverlayRowRole::Header | OverlayRowRole::Status => {
                            this.render_result_heading(row, band.slots.start == 0)
                        }
                        OverlayRowRole::Calculator => {
                            let layout = if grid {
                                ResultRowLayout::GridCalculator
                            } else {
                                ResultRowLayout::SearchCalculator
                            };
                            this.render_result(index, layout, cx)
                        }
                        _ => {
                            let layout = if grid {
                                ResultRowLayout::GridDetail
                            } else {
                                ResultRowLayout::SearchList
                            };
                            this.render_result(index, layout, cx)
                        }
                    }
                };
                // List 0.2.2 positions each virtual item at the list origin and
                // supplies its full width, ignoring horizontal list padding.
                // Inset the actual band so neither its fill nor its hitbox
                // extends into the rail. The list still handles wheel events
                // across the entire viewport, including the rail itself.
                div()
                    .w_full()
                    .pl(px(left))
                    .pr(px(right))
                    .child(item)
                    .into_any_element()
            }),
        )
        .flex_1()
        .min_h(px(0.0))
        .when(grid, |list| list.pt(px(4.0)).pb(px(2.0)));

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button.is_none() && this.last_pointer != Some(event.position) {
                    this.results_bar.update(cx, |bar, cx| bar.note_viewport_activity(cx));
                }
            }))
            .child(results)
            .child(ResultsScrollbar::element(
                self.results_bar.clone(),
                self.theme.scrollbar_thumb,
                grid,
                reserve_gutter,
            ))
            .child(ResultsScrollbar::wheel_capture(self.results_bar.clone()))
            .into_any_element()
    }

    fn change_app_page(&self, revision: u64, forward: bool) {
        if self.rows_revision == revision && self.app_library.and_then(|p| p.adjacent(forward)).is_some() {
            let _ = self.events.send(OverlayEvent::AppLibraryPage { revision, forward });
        }
    }

    fn app_library_header(&self, page: super::model::AppPage, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let revision = self.rows_revision;
        let button = |forward: bool, cx: &mut Context<Self>| {
            let enabled = page.adjacent(forward).is_some();
            let label = if forward { "Next" } else { "Previous" };
            div()
                .id(label)
                .flex().items_center().h(px(26.)).px(px(10.)).rounded(theme.r_sm)
                .when(enabled, |item| {
                    item.text_color(theme.text).cursor_pointer()
                        .hover(move |style| style.bg(theme.hover))
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.change_app_page(revision, forward);
                        }))
                })
                .when(!enabled, |item| item.opacity(0.5))
                .child(label)
        };
        div()
            .flex().items_center().gap(px(8.))
            .flex_shrink_0().h(px(41.)).pt(px(3.)).pl(px(18.)).pr(px(9.))
            .text_size(px(12.5)).line_height(px(16.)).text_color(theme.secondary_label())
            .child(div().text_size(px(14.)).line_height(px(20.)).text_color(theme.text).font_weight(gpui::FontWeight::SEMIBOLD).child("All apps"))
            .when(page.pages > 0, |row| row.child(format!("{} apps", page.total)))
            .when(page.pages > 1, |row| {
                row.child(div().flex_1())
                    .child(button(false, cx))
                    .child(format!("{} / {}", page.index + 1, page.pages))
                    .child(button(true, cx))
            })
            .into_any_element()
    }

    fn render_notice(&self, message: impl Into<SharedString>, compact: bool) -> AnyElement {
        div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .items_center()
            .justify_center()
            .px(self.theme.pad_x)
            .when(compact, |notice| notice.py(px(8.0)))
            .text_center()
            .text_size(px(12.5))
            .line_height(px(20.0))
            .text_color(self.theme.secondary_label())
            .child(message.into())
            .into_any_element()
    }

    fn render_result_heading(&self, row: &RowView, first: bool) -> AnyElement {
        div()
            .h(px(heading_height(first)))
            .pt(px(if first { 2.0 } else { 12.0 }))
            .px(px(12.0))
            .text_size(px(11.0))
            .line_height(px(14.0))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(self.theme.secondary_label())
            .text_ellipsis()
            .child(row.title.clone())
            .into_any_element()
    }

    fn result_artwork(
        &self,
        artwork: Artwork,
        path: &str,
        kind: &str,
        slot: ArtworkSlot,
    ) -> AnyElement {
        let size = slot.size();
        let raster = |image: gpui::Img| {
            image
                .size(px(size))
                .flex_shrink_0()
                .when(matches!(slot, ArtworkSlot::Tile), |image| {
                    image.rounded(px(TILE_RADIUS_DIP))
                })
                .into_any_element()
        };
        let blank = || div().size(px(size)).flex_shrink_0().into_any_element();
        let missing = || {
            raster(if kind == "file" {
                file_image()
            } else {
                missing_image(self.theme.mode)
            })
        };
        let icon = self.icons.get(path);
        match artwork {
            Artwork::Blank => blank(),
            Artwork::ShowApps => {
                glyph("show-apps.svg", size, gpui::rgb(0x888888).into()).into_any_element()
            }
            Artwork::Folder => raster(folder_image()),
            Artwork::Command(path) => glyph(path, size, self.theme.text).into_any_element(),
            Artwork::Web => match icon {
                Some(icon) => {
                    let image = icon.image_for(self.theme.mode);
                    raster(slot.cached_image(image.image.clone(), &image.tile))
                }
                None => raster(web_image(self.theme.mode)),
            },
            Artwork::Cached => match icon {
                Some(icon) => {
                    let image = icon.image_for(self.theme.mode);
                    raster(slot.cached_image(image.image.clone(), &image.tile))
                }
                None if path.is_empty() || self.icon_loads.missing.contains_key(path) => missing(),
                None => blank(),
            },
        }
    }

    fn render_result(
        &self,
        index: usize,
        layout: ResultRowLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[index];
        match row.role {
            // Section headers and status lines are chrome, not rows.
            OverlayRowRole::Header => div()
                .pt_2()
                .pb_1()
                .px(px(10.0))
                .text_xs()
                .text_color(self.theme.text_faint)
                .child(row.title.clone())
                .into_any_element(),
            OverlayRowRole::Status => div()
                .px(px(10.0))
                .py(px(4.0))
                .text_sm()
                .text_color(self.theme.text_faint)
                .child(row.title.clone())
                .into_any_element(),
            _ => {
                let thumbnail = row
                    .thumbnail
                    .as_ref()
                    .and_then(|thumb| self.thumbnails.get(&thumb.key))
                    .map(|thumb| &thumb.image);
                let icon = match thumbnail {
                    // A thumbnail fills the icon slot; an app icon sits in it.
                    Some(image) => Some(
                        img(ImageSource::Image(image.clone()))
                            .size(px(28.0))
                            .rounded(self.theme.r_sm)
                            .into_any_element(),
                    ),
                    None if !matches!(layout, ResultRowLayout::List) => Some(self.result_artwork(
                        row.artwork,
                        &row.icon_path,
                        &row.kind,
                        if matches!(layout, ResultRowLayout::SearchList) && row.kind == "app" {
                            ArtworkSlot::SearchListApp
                        } else {
                            ArtworkSlot::Detail
                        },
                    )),
                    None => self.icons.get(&row.icon_path).map(|icon| {
                        img(ImageSource::Image(
                            icon.image_for(self.theme.mode).image.clone(),
                        ))
                        .size(px(16.0))
                        .into_any_element()
                    }),
                };
                // An image clip has no text; name it rather than leave a
                // blank row.
                let title = if row.title.is_empty() && row.thumbnail.is_some() {
                    "Image".to_string()
                } else {
                    row.title.clone()
                };
                let subtitle =
                    (!row.subtitle.is_empty()).then(|| SharedString::from(row.subtitle.clone()));
                let grid_detail = matches!(layout, ResultRowLayout::GridDetail);
                let search_list = matches!(
                    layout,
                    ResultRowLayout::SearchList | ResultRowLayout::SearchCalculator
                );
                let pin = row
                    .pin
                    .as_ref()
                    .filter(|_| !matches!(layout, ResultRowLayout::List));
                let element = result_row_with_icon(
                    self.theme,
                    row.selected,
                    title,
                    if grid_detail || (search_list && row.has_url) {
                        None
                    } else {
                        subtitle.clone()
                    },
                    pin.map(|pin| self.render_pin_control(index, pin, false, cx)),
                    icon,
                    layout,
                );
                div()
                    .id((self.row_element_scope.clone(), index))
                    .when(pin.is_some(), |row| row.group("pin-result"))
                    .on_mouse_move(self.highlight_on_pointer_move(index, cx))
                    .when(!self.bento_view, |row| row.on_mouse_up(
                        gpui::MouseButton::Right, self.result_menu_opener(index, cx),
                    ))
                    .on_click(self.activate_element(index, cx))
                    .when(search_list, |row| row.cursor_pointer())
                    .when_some(subtitle.filter(|_| grid_detail), |row, path| {
                        row.tooltip(tooltip(self.theme, path))
                    })
                    .child(element)
                    .when_some(self.pointer_probe.clone(), |row, probe| {
                        row.relative().child(pointer_probe_element(index, probe))
                    })
                    .into_any_element()
            }
        }
    }
}

impl Client for PanelSpike {
    const ROLE: &'static str = "Launcher";

    fn surface(&mut self) -> &mut Surface {
        &mut self.surface
    }

    fn layout(&self, window: &Window, raw: isize) -> Layout {
        if owned_window::custom_edge() {
            if let (Some((w, h, dpi)), Some(s)) = (Layout::measured(window, raw), owned_window::sheet()) {
                Layout::sheets(w, h, dpi, super::gpui_acrylic::Sheet {
                    x: s.left, y: s.top, w: s.width, h: s.height, radius_dip: 16,
    shape: crate::overlay::dock_shape::SheetShape::Rounded,
                }, None)
            } else {
                Layout::single(window, raw, 16)
            }
        } else {
            Layout::Waiting
        }
    }

    fn style(&self) -> (crate::config::PanelBackground, ThemeMode) {
        // A selected, permitted lens keeps the lower target free for its plan
        // to be published (and started from the next draw); a refused plan or
        // a failed one leaves the window on its clipped Acrylic fallback.
        let wants = owned_window::waiting_for_optics()
            || (owned_window::optics_selected() && !owned_window::is_active());
        let background = launcher_surface::acrylic_background(
            self.background,
            wants,
            super::refraction::launcher::busy(),
        );
        (background, self.base_mode)
    }
}

impl Render for PanelSpike {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // All launcher modes use panel_root(), including the early returns
        // for Media, Power, Clipboard and What's New.
        let closing = owned_window::is_closing();
        if !closing {
            if owned_window::advance_motion(Instant::now()) {
                window.request_animation_frame();
            }
            self.sync_material_owner();
            if owned_window::retry_optics(Instant::now()) {
                window.request_animation_frame();
            }
        }
        let had_layer = self.surface.has_layer() || self.surface.live();
        self.acrylic_live = self.draw_acrylic(window, cx);
        if closing && owned_window::closing_face() == Some(launcher_surface::Face::Frost)
            && !self.acrylic_live
        {
            // A missing clip cannot be replaced by a new material during
            // the noninteractive exit. Retire the actual HWND instead.
            owned_window::cancel_close();
        }
        // Start the lower optical lens only after any clipped Acrylic layer
        // has released the same DirectComposition target. The plan itself was
        // published by the posted placement (`owned_window::apply`). With no
        // layer to release the worker starts in this frame instead of waiting
        // for the next draw, shortening the pending reveal.
        if !closing && !self.surface.has_layer() && !self.surface.live()
            && let Some(plan) = super::refraction::launcher::startable()
        {
            if !had_layer {
                if super::refraction::launcher::start(plan) {
                    cx.notify();
                }
            } else {
                let weak = cx.weak_entity();
                window.on_next_frame(move |_, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if owned_window::is_closing() || view.surface.has_layer() || view.surface.live() {
                            return;
                        }
                        if super::refraction::launcher::start(plan) {
                            cx.notify();
                        }
                    });
                });
                window.request_animation_frame();
            }
        }
        if !closing {
            self.apply_foreground(self.base_mode, cx);
            // Start the reveal clock as soon as the usable face exists; the
            // private owner timer drives every morph/fade frame from here.
            owned_window::prime_reveal(!self.reveal_face_pending());
        }
        if self.ink_transition.active() {
            window.request_animation_frame();
        }
        let theme = self.theme;
        self.prune_result_menu();
        if let Some((surface, height)) = self.secondary_surface() {
            if only_mode() {
                owned_window::request_height(height);
            }
            let (key, view): (usize, AnyElement) = match surface {
                SecondarySurface::Power(snapshot) => {
                    if !closing && !self.power_focus.is_focused(window) {
                        window.focus(&self.power_focus);
                    }
                    (1, self.render_power(snapshot, cx))
                }
                SecondarySurface::Notes => (2, self.render_notes(window, cx)),
                SecondarySurface::Media => (3, self.render_media(cx)),
                SecondarySurface::Clipboard => (4, self.render_clipboard(window, cx)),
            };
            let view = if self.search.read(cx).allows_motion() {
                div()
                    .size_full()
                    .child(view)
                    .with_animation(
                        ("launcher-surface", key),
                        Animation::new(motion::CONTENT),
                        |view, t| view.opacity(1. - 0.18 * (1. - t).powi(3)),
                    )
                    .into_any_element()
            } else {
                view
            };
            return view;
        }
        if !closing && std::mem::take(&mut self.restore_power_focus) {
            window.focus(&self.search.read(cx).focus_handle(cx));
        }
        let visible = self.visible_indices();
        let content = self.content_for(&visible);
        if only_mode() {
            owned_window::request_height(self.owned_height_dip(
                &content,
                &visible,
                f32::from(window.viewport_size().width),
            ));
        }
        if !self.bento_view && matches!(content, LauncherContent::Bare | LauncherContent::Waiting) {
            if self.results_layout.take().is_some() {
                self.results_bar.update(cx, |bar, _| bar.reset());
            }
            self.pointer_probe = None;
            self.probe_on_render = false;
            return self
                .panel_root()
                .text_color(theme.text)
                .font_family(LauncherType::family())
                .capture_key_down(cx.listener(Self::capture_result_key))
                .on_key_down(cx.listener(Self::handle_key))
                .child(self.render_search_row(false, window, cx))
                .into_any_element();
        }
        self.prepare_pointer_probe(window, cx);
        if !matches!(content, LauncherContent::Results) && self.results_layout.take().is_some() {
            self.results_bar.update(cx, |bar, _| bar.reset());
        }
        let header = self.render_search_row(true, window, cx);
        self.panel_root()
            .flex()
            .flex_col()
            .text_color(theme.text)
            .font_family(LauncherType::family())
            .capture_key_down(cx.listener(Self::capture_result_key))
            .on_mouse_move(cx.listener(Self::remember_pointer))
            .on_key_down(cx.listener(Self::handle_key))
            .child(header)
            .child(if let Some(page) = self.app_library {
                self.app_library_header(page, cx)
            } else {
                div()
                    .px(px(9.0)).pt(px(9.0)).pb(px(6.0))
                    .flex()
                    .flex_shrink_0()
                    .gap(px(2.0))
                    .items_center()
                    .children(Tab::ALL.map(|tab| {
                        let active = tab == self.active_tab;
                        div()
                            .id(tab.label())
                            .px(px(8.0))
                            .py(px(1.0))
                            .rounded(theme.r_sm)
                            .text_xs()
                            .h(px(26.0)).px(px(10.0)).flex().items_center()
                            .text_size(px(12.5)).font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(if active { theme.text } else { theme.secondary_label() })
                            .bg(if active { theme.sel } else { gpui::rgba(0) })
                            .hover(move |style| style.bg(theme.hover))
                            .active(move |style| style.bg(theme.pressed))
                            .child(tab.label())
                            .on_click(cx.listener(
                                move |this, _: &gpui::ClickEvent, _window, cx| {
                                    this.set_tab(tab, cx)
                                },
                            ))
                    }))
                    .into_any_element()
            })
            .child({
                let key = match &content {
                    LauncherContent::Status(_) => 1,
                    LauncherContent::Filtered => 2,
                    LauncherContent::Bare | LauncherContent::Waiting => 3,
                    LauncherContent::Results => {
                        let page = self.app_library.map_or(0, |p| p.index + 1);
                        16 + usize::from(self.grid_view)
                            + 2 * usize::from(self.app_library.is_some())
                            + 4 * page
                    }
                };
                let body = match content {
                    LauncherContent::Status(message) => self.render_notice(message, true),
                    LauncherContent::Filtered => self.render_notice("Nothing in this tab", false),
                    LauncherContent::Results => div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .pb(px(6.0))
                        .child(self.render_results(visible, window, cx))
                        .into_any_element(),
                    LauncherContent::Bare | LauncherContent::Waiting => {
                        div().flex_1().into_any_element()
                    }
                };
                if self.search.read(cx).allows_motion() {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(body)
                        .with_animation(
                            ("launcher-content", key),
                            Animation::new(motion::CONTENT),
                            |body, t| body.opacity(1. - 0.18 * (1. - t).powi(3)),
                        )
                        .into_any_element()
                } else {
                    body
                }
            })
            .child(self.render_footer(cx))
            .when_some(self.render_result_menu(window, cx), |panel, menu| panel.relative().child(menu))
            .into_any_element()
    }
}

/// GPUI 0.2 can show a modal startup error without a DXGI 1.6 factory.
/// Preflight on the owning thread before starting either application.
pub(super) fn runtime_available() -> bool {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, IDXGIFactory6};
    unsafe { CreateDXGIFactory2::<IDXGIFactory6>(Default::default()) }.is_ok()
}

/// Start after the Tao coordinator exists. OwnerGuard also handles an early
/// return or a failed thread spawn, before any native window is available.
pub(crate) fn spawn(
    proxy: tao::event_loop::EventLoopProxy<super::host::UiCommand>,
    state: Arc<SharedState>,
    icon_cache: Arc<IconCache>,
    event_tx: Sender<OverlayEvent>,
) {
    let (commands, incoming) = async_channel::unbounded();
    if PANEL_COMMANDS.set(commands.clone()).is_err() {
        return;
    }
    let mut guard = OwnerGuard(only_mode().then(|| proxy.clone()));
    let settings = settings::Service::new();
    let thread = std::thread::Builder::new().name("nex-launcher-gpui".into());
    let result = thread.spawn(move || {
        if !runtime_available() {
            crate::logging::warn("[gpui] DXGI 1.6 unavailable; native launcher cannot start");
            return;
        }
        let started = Instant::now();
        let comparison_theme = None;
        let theme = {
            let state = state.lock().unwrap_or_else(|error| error.into_inner());
            Theme::for_mode(ThemeMode::for_panel(
                state.panel_background,
                state.theme,
                comparison_theme,
            ))
        };
        let app = Application::new().with_assets(LauncherAssets);
        app.run(move |cx: &mut App| {
            let (mirror_wake, mirror_tick) = MirrorWake::channel();
            initialize_launcher_typography(cx);
            let bounds = Bounds::centered(None, size(px(owned_geometry::WIDTH as f32), px(SEARCH_HEIGHT)), cx);
            let host_state = state.clone();
            let window = match cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    kind: WindowKind::PopUp,
                    // Only the launcher host may resize this window.
                    is_resizable: false,
                    titlebar: Some(TitlebarOptions {
                        title: Some("Nex GPUI spike".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    // GPUI's Transparent installs ACCENT_ENABLE_TRANSPARENTGRADIENT
                    // over DWM. Opaque keeps that accent disabled; the actual DComp
                    // target still clears to transparent black for our shaped face.
                    window_background: WindowBackgroundAppearance::Opaque,
                    // Never steal focus from the real panel.
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                |window, cx| {
                    let events = event_tx.clone();
                    let query_state = state.clone();
                    let search = cx.new(|cx| {
                        SearchInput::new(theme, "Type to search", query_state, event_tx, cx)
                    });
                    let focus = search.read(cx).focus_handle(cx);
                    window.focus(&focus);
                    cx.new(move |cx: &mut Context<PanelSpike>| {
                        if only_mode() {
                            cx.observe_window_activation(window, |panel, _, cx| {
                                // WM_ACTIVATE may arrive after our foreground request.
                                // Trust the actual foreground/focus HWNDs, not a stale
                                // GPUI activation callback, and never steal foreground here.
                                let show = panel.state.lock().ok().filter(|s| s.visible).map(|s| s.show_id);
                                let (Some(show), Some(hwnd)) = (show, owner_hwnd()) else { return };
                                let focused = owned_focus::focus_if_foreground(&mut OwnerKeyboard(hwnd as _));
                                let foreground = unsafe { GetForegroundWindow() } == hwnd as _;
                                let departed = panel.state.lock().is_ok_and(|mut s| {
                                    if !s.visible || s.show_id != show { return false; }
                                    s.has_focus = focused && foreground;
                                    super::hotkey::set_overlay_focus(s.has_focus);
                                    if foreground {
                                        s.native_foreground_show = Some(show);
                                    }
                                    s.native_foreground_departed(show, !foreground)
                                });
                                if departed {
                                    // The task switcher can briefly leave no foreground.
                                    // Revalidate after the switch settles, on the runtime worker.
                                    let events = panel.events.clone();
                                    let executor = cx.background_executor();
                                    let delay = executor.timer(Duration::from_millis(100));
                                    executor.spawn(async move {
                                        delay.await;
                                        let _ = events.send(OverlayEvent::NativeForegroundLost(show));
                                    }).detach();
                                }
                            })
                            .detach();
                        }
                        PanelSpike::new(
                            theme,
                            comparison_theme,
                            search,
                            state,
                            icon_cache,
                            events,
                            mirror_tick,
                            cx,
                        )
                    })
                },
            ) {
                Ok(window) => window,
                Err(error) => {
                    crate::logging::warn(&format!("[gpui] panel spike window failed: {error}"));
                    return;
                }
            };

            let hwnd = window
                .update(cx, |_, window, _| match window.window_handle() {
                    Ok(handle) => match handle.as_raw() {
                        raw_window_handle::RawWindowHandle::Win32(win32) => win32.hwnd.get(),
                        _ => 0,
                    },
                    Err(_) => 0,
                })
                .unwrap_or(0);
            #[cfg(target_os = "windows")]
            if hwnd != 0 {
                if only_mode() && !owned_window::install(hwnd) {
                    crate::logging::warn(
                        "[gpui] could not install native launcher geometry",
                    );
                    return;
                }
                apply_panel_styles(hwnd as _);
                SPIKE_HWND.store(hwnd, Ordering::SeqCst);
                native_dock::start(cx, proxy.clone());
                super::bar::native::install(cx);
                settings.install(cx);
                if only_mode() {
                    let tx = commands.clone();
                    let mut launcher = Some(window.into());
                    cx.on_window_closed(move |cx| {
                        // A secondary surface may outlive the launcher. Its close
                        // must not stop search, nor may its continued existence
                        // postpone fallback when the launcher itself is gone.
                        if visibility::take_closed_owner(&mut launcher, &cx.windows()) {
                            SPIKE_HWND.store(0, Ordering::Release);
                            owned_window::hide();
                            tx.close();
                        }
                    })
                    .detach();
                }
                // Once installed the receiver owns fallback for its whole lifetime.
                let owner_guard = OwnerGuard(guard.0.take());
                cx.spawn(async move |cx| {
                    let _owner_guard = owner_guard;
                    let mut visibility = PanelVisibility::default();
                    while let Ok(command) = incoming.recv().await {
                        // close() leaves buffered commands readable. Never run
                        // even a queued Hide on a destroyed (possibly reused) HWND.
                        if SPIKE_HWND.load(Ordering::Acquire) != hwnd {
                            break;
                        }
                        // Apply only the newest pending intent. In particular, a
                        // show followed by hide during creation must stay hidden.
                        // HideSync is a barrier: if an immediate reopen follows
                        // it, the native HWND must actually hide before we ack.
                        let mut first = Some(command);
                        let mut ack = None;
                        let action = visibility.apply(std::iter::from_fn(|| {
                            if ack.is_some() {
                                return None;
                            }
                            let (command, barrier) =
                                first.take().or_else(|| incoming.try_recv().ok())?;
                            ack = barrier;
                            Some(command)
                        }));
                        if action.resets_hover() {
                            reset_hover(window.into(), cx);
                        }
                        match action {
                            PanelAction::None => {}
                            PanelAction::Hide | PanelAction::Dismiss => {
                                let animate = action == PanelAction::Dismiss && only_mode()
                                    && window.update(cx, |panel, _, _| panel.material_face).ok()
                                        .is_some_and(owned_window::begin_close);
                                if animate {
                                    // Runtime visibility/focus is already false.
                                    // The owner timer will hide regardless of
                                    // animation frame delivery.
                                    mirror_wake.set_visible(false);
                                    // Outside a view paint there is no current_view;
                                    // request_animation_frame() would unwrap None inside
                                    // GPUI's dispatcher. Mark both view and window dirty;
                                    // begin_close() already posted WM_GPUI_FORCE_UPDATE.
                                    let _ = window.update(cx, |_, window, cx| {
                                        window.refresh();
                                        cx.notify();
                                    });
                                    continue;
                                }
                                owned_window::hide();
                                unsafe { ShowWindow(hwnd as _, SW_HIDE) };
                                mirror_wake.set_visible(false);
                                // The hidden window's GPUI swap chain still holds the
                                // last visible frame; Windows sends no paint to a hidden
                                // window, so force one transparent frame now. The next
                                // reveal then never displays stale content first.
                                let _ = window.update(cx, |_, _, cx| cx.notify());
                                unsafe {
                                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                                        hwnd as _,
                                        0x0400 + 5, // WM_USER + 5, GPUI force update
                                        0,
                                        0,
                                    )
                                };
                            }
                            PanelAction::Focus | PanelAction::RetryFocus => {
                                let retry = action == PanelAction::RetryFocus;
                                if !retry { owned_window::finish_reveal(); }
                                let foreground = unsafe { GetForegroundWindow() } == hwnd as _;
                                let id = host_state.lock().ok().and_then(|s| {
                                    (visibility.accepts_native(s.visible, s.show_id)
                                        && (!retry || foreground || s.native_foreground_show != Some(s.show_id)))
                                        .then_some(s.show_id)
                                });
                                if let Some(id) = id {
                                    // An explicit refocus is allowed, but an automatic startup
                                    // retry cannot pull a switched-away app out of foreground.
                                    focus_native_panel(hwnd);
                                    record_native_foreground(&host_state, id, hwnd);
                                }
                            }
                            PanelAction::Show(generation, entry) => {
                                // A reopen can arrive between mirror ticks. Use the
                                // latest host palette before requesting native reveal.
                                if only_mode() {
                                    // Geometry can resume a same-source reverse
                                    // interruption. Never reuse its pixels or
                                    // optical receipt across the new generation.
                                    let seed = owned_window::reopen_seed(entry);
                                    // Coalescing an intervening Hide does not
                                    // authorize reusing the previous frame.
                                    if owned_window::is_active() {
                                        owned_window::hide();
                                        unsafe { ShowWindow(hwnd as _, SW_HIDE) };
                                    }
                                    let show = window.update(cx, |panel, window, cx| {
                                        let id = {
                                            let s = panel.state.lock().ok()?;
                                            visibility
                                                .accepts_native(s.visible, s.show_id)
                                                .then_some(s.show_id)?
                                        };
                                        panel.sync_host(cx);
                                        panel.maintain_frame(cx);
                                        panel.prepare_show(cx);
                                        window.focus(&panel.search.read(cx).focus_handle(cx));
                                        let indices = panel.visible_indices();
                                        let height = panel.owned_height_dip(
                                            &panel.content_for(&indices),
                                            &indices,
                                            owned_geometry::WIDTH as f32,
                                        );
                                        Some((id, height))
                                    });
                                    let (id, height) = match show {
                                        Ok(Some(layout)) => layout,
                                        Ok(None) => continue,
                                        Err(_) => return, // owner guard reports terminal loss
                                    };
                                    if host_state.lock().is_ok_and(|s| {
                                        visibility.accepts_native(s.visible, s.show_id)
                                    }) {
                                        if !owned_window::show(hwnd, height, entry, seed) {
                                            crate::logging::warn(
                                                "[gpui] native placement rejected; next open can retry",
                                            );
                                            owned_window::hide();
                                            unsafe {
                                                ShowWindow(hwnd as _, SW_HIDE);
                                            }
                                            mirror_wake.set_visible(false);
                                            let _ = proxy.send_event(
                                                super::host::UiCommand::NativeShowRejected(id),
                                            );
                                            continue;
                                        }
                                        // Never hold the host mutex across Win32 focus/placement;
                                        // either can synchronously dispatch activation callbacks.
                                        if !host_state.lock().is_ok_and(|mut s| {
                                            if !visibility.accepts_native(s.visible, s.show_id) {
                                                return false;
                                            }
                                            s.hwnd = hwnd;
                                            true
                                        }) {
                                            owned_window::hide();
                                            unsafe {
                                                ShowWindow(hwnd as _, SW_HIDE);
                                            }
                                            continue;
                                        }
                                        super::hotkey::set_overlay_hwnd(hwnd);
                                        focus_native_panel(hwnd);
                                        record_native_foreground(&host_state, id, hwnd);
                                        let _ = proxy
                                            .send_event(super::host::UiCommand::NativeShown(id));
                                    } else {
                                        continue;
                                    }
                                }
                                mirror_wake.set_visible(true);
                                if only_mode() {
                                    // Explorer may take foreground back after Win.
                                    // Do not let a retry outlive its show session.
                                    let tx = commands.clone();
                                    let delay =
                                        cx.background_executor().timer(Duration::from_millis(250));
                                    cx.background_executor()
                                        .spawn(async move {
                                            delay.await;
                                            let _ =
                                                tx.try_send((PanelCommand::RetryFocus(generation), None));
                                        })
                                        .detach();
                                }
                            }
                        }
                        if let Some(ack) = ack {
                            ack.complete();
                        }
                    }
                })
                .detach();
            }
            crate::logging::info(&format!(
                "[gpui] panel spike window up in {:?} (hwnd={hwnd})",
                started.elapsed()
            ));
        });
    });
    if let Err(error) = result {
        crate::logging::warn(&format!("[gpui] launcher thread unavailable: {error}"));
    }
}

fn send_panel_command(command: PanelCommand) {
    if let Some(tx) = PANEL_COMMANDS.get() {
        let _ = tx.try_send((command, None));
    }
}

pub(super) fn hide_ack(ack: super::host::HideAck) {
    if let Some(tx) = PANEL_COMMANDS.get() {
        // A failed send also drops the acknowledgement, releasing either waiter.
        let _ = tx.try_send((PanelCommand::HardHide, Some(ack)));
    } else {
        ack.complete();
    }
}

pub(super) fn show_owned(id: u64, entry: LauncherEntry) {
    send_panel_command(PanelCommand::OwnedShow(id, entry));
}

pub(crate) fn set_visible(visible: bool) {
    send_panel_command(if visible { PanelCommand::Visibility(true) } else { PanelCommand::HardHide });
}

pub(super) fn dismiss_visible() {
    send_panel_command(PanelCommand::Dismiss);
}

pub(crate) fn focus_visible() {
    send_panel_command(PanelCommand::Refocus);
}

#[cfg(target_os = "windows")]
fn record_native_foreground(state: &SharedState, show: u64, hwnd: isize) {
    if unsafe { GetForegroundWindow() } == hwnd as _
        && let Ok(mut state) = state.lock()
        && state.visible && state.show_id == show
    {
        state.native_foreground_show = Some(show);
    }
}

#[cfg(target_os = "windows")]
fn focus_native_panel(spike: isize) {
    let mut target = OwnerKeyboard(spike as _);
    if !owned_focus::acquire(&mut target) {
        crate::logging::info("[gpui] native keyboard focus not acquired");
    }
}

#[cfg(target_os = "windows")]
struct OwnerKeyboard(windows_sys::Win32::Foundation::HWND);

#[cfg(target_os = "windows")]
impl owned_focus::Target for OwnerKeyboard {
    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.0) != 0 }
    }
    fn foreground(&self) -> bool {
        unsafe { GetForegroundWindow() == self.0 }
    }
    fn bring_forward(&mut self) {
        force_foreground(self.0 as isize);
    }
    fn active(&self) -> bool {
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() == self.0 }
    }
    fn activate(&mut self) {
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow(self.0); }
    }
    fn focused(&self) -> bool {
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == self.0 }
    }
    fn focus(&mut self) {
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.0); }
    }
}

/// Takes the foreground even when Windows' foreground lock says no, by
/// attaching to the current foreground thread first. Same idea as the app's
/// `request_foreground`.
#[cfg(target_os = "windows")]
fn force_foreground(hwnd: isize) {
    unsafe {
        SetForegroundWindow(hwnd as _);
        let foreground = GetForegroundWindow();
        if foreground == hwnd as _ || foreground.is_null() {
            return;
        }
        let foreground_thread = GetWindowThreadProcessId(foreground, std::ptr::null_mut());
        let current_thread = GetCurrentThreadId();
        if foreground_thread != 0 && foreground_thread != current_thread
            && AttachThreadInput(current_thread, foreground_thread, 1) != 0
        {
            SetForegroundWindow(hwnd as _);
            AttachThreadInput(current_thread, foreground_thread, 0);
        }
        // SetActiveWindow/SetFocus are applied *after* we are back on the
        // owner's own queue, not on a temporarily attached external queue.
    }
}

#[cfg(target_os = "windows")]
fn apply_panel_styles(hwnd: windows_sys::Win32::Foundation::HWND) {
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW;
        // Keep the renderer's composition flags while making the owner
        // interactive. Nothing follows or attaches to the Tao HWND.
        let ex_style = (WS_EX_TOOLWINDOW | WS_EX_TOPMOST) as isize
            | (GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
                & !((WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) as isize));
        let previous = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE
            | windows_sys::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED;
        let topmost = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        // Capture exclusion is the shipping behaviour; the spike opt-out is
        // what lets a screenshot of the GPUI window be taken for UI debugging.
        let capture = if std::env::var("NEX_GPUI_SPIKE_CAPTURE").as_deref() == Ok("1") {
            crate::logging::info("[gpui] capture exclusion disabled for this run");
            -1
        } else {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
        };
        owned_window::set_capture_excluded(capture > 0);
        crate::logging::info(&format!(
            "[gpui] styles previous_ex=0x{previous:x} interactive=true topmost={topmost} capture_exclusion={capture}"
        ));
    }
}

// The GPUI-enabled binary has a single Launcher owner. Keeping this static
// across failures prevents the Tao coordinator from becoming a WebView host.
pub(crate) fn launcher_unavailable() -> bool {
    NATIVE_FAILED.load(Ordering::Acquire)
}

pub(crate) fn enabled() -> bool { !launcher_unavailable() }

pub(super) fn launcher_loop_requested() -> bool { true }

pub(crate) fn only_mode() -> bool { true }

pub(super) fn requested_only() -> bool { only_mode() }

#[cfg(test)]
mod tests {
    #[test]
    fn gpui_hover_exit_uses_signed_off_client_coordinates() {
        let packed = super::HOVER_EXIT as u32;
        assert_eq!(packed as i16, -1);
        assert_eq!((packed >> 16) as i16, -1);
    }

    #[test]
    fn gpui_grid_tiles_match_the_webview_result_roles() {
        use super::{OverlayRowRole as Role, is_grid_tile};

        assert!(is_grid_tile(Role::Item, "app"));
        assert!(is_grid_tile(Role::TopHit, "app"));
        assert!(is_grid_tile(Role::QuickLaunch, ""));
        assert!(is_grid_tile(Role::ShowAllApps, ""));
        assert!(!is_grid_tile(Role::Item, "file"));
        assert!(!is_grid_tile(Role::Calculator, "calculator"));
        assert!(!is_grid_tile(Role::Header, "app"));
        assert!(!is_grid_tile(Role::Status, ""));
    }

    use super::{CachedIcon, ICON_LOAD_BATCH, ICON_MISS_RETRY, IconLoads, prune_icons, row_views};
    use crate::overlay::model::{OverlayRow, OverlayRowRole, QuickLaunchItem, ShimState};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn gpui_build_uses_the_native_launcher_and_shared_loop() {
        assert!(super::only_mode());
        assert!(super::requested_only());
        assert!(super::launcher_loop_requested());
    }

    #[test]
    fn gpui_cold_show_waits_for_owner_without_getting_lost() {
        use super::{PanelAction, PanelCommand, PanelVisibility};
        let (tx, rx) = async_channel::unbounded();
        tx.try_send(PanelCommand::Visibility(true)).unwrap();
        let mut owner = PanelVisibility::default();
        assert_eq!(
            owner.apply(std::iter::from_fn(|| rx.try_recv().ok())),
            PanelAction::Show(1, super::LauncherEntry::Direct)
        );
        assert_eq!(owner.apply([PanelCommand::Refocus]), PanelAction::Focus);
    }

    #[test]
    fn gpui_hide_before_ready_does_not_flash_a_window() {
        use super::{PanelAction, PanelCommand, PanelVisibility};
        let mut owner = PanelVisibility::default();
        assert_eq!(
            owner.apply([
                PanelCommand::Visibility(true),
                PanelCommand::Visibility(false)
            ]),
            PanelAction::None
        );
        assert_eq!(
            owner.apply([PanelCommand::RetryFocus(1)]),
            PanelAction::None
        );
    }

    #[test]
    fn gpui_focus_retry_cannot_cross_hide_and_reopen() {
        use super::{PanelAction, PanelCommand, PanelVisibility};
        let mut owner = PanelVisibility::default();
        assert_eq!(
            owner.apply([PanelCommand::Visibility(true)]),
            PanelAction::Show(1, super::LauncherEntry::Direct)
        );
        assert_eq!(
            owner.apply([PanelCommand::Visibility(false)]),
            PanelAction::Hide
        );
        assert_eq!(
            owner.apply([PanelCommand::Visibility(true)]),
            PanelAction::Show(3, super::LauncherEntry::Direct)
        );
        assert_eq!(
            owner.apply([PanelCommand::RetryFocus(1)]),
            PanelAction::None
        );
        assert_eq!(
            owner.apply([PanelCommand::RetryFocus(3)]),
            PanelAction::RetryFocus
        );
    }

    fn row(title: &str, path: &str, icon_path: &str) -> OverlayRow {
        OverlayRow {
            role: OverlayRowRole::Item,
            result_index: None,
            kind: "app".to_string(),
            title: title.to_string(),
            path: path.to_string(),
            url: None,
            icon_path: icon_path.to_string(),
            clipboard_thumbnail: None,
            clipboard_preview: None,
            tile_size: None,
            command_kind: String::new(),
            launch_count: 0,
            last_launched_at: 0,
        }
    }

    #[test]
    fn gpui_launcher_distinguishes_bare_waiting_and_filtered_states() {
        use super::{LauncherContent, launcher_content};
        assert_eq!(
            launcher_content(false, false, [], "", false),
            LauncherContent::Bare
        );
        assert_eq!(
            launcher_content(false, false, [], "", true),
            LauncherContent::Waiting
        );
        assert_eq!(
            launcher_content(true, false, [], "", false),
            LauncherContent::Filtered
        );
        assert_eq!(
            launcher_content(true, true, [], "", false),
            LauncherContent::Results
        );
    }

    #[test]
    fn gpui_host_status_is_visible_without_rows_and_not_duplicated() {
        use super::{LauncherContent, launcher_content};
        assert_eq!(
            launcher_content(false, false, [], " Search failed ", false),
            LauncherContent::Status("Search failed".into())
        );
        assert_eq!(
            launcher_content(false, false, ["Indexing…"], "Indexing…", true),
            LauncherContent::Status("Indexing…".into())
        );
        assert_eq!(
            launcher_content(
                false,
                false,
                ["Indexer unavailable"],
                "Previous notice",
                false
            ),
            LauncherContent::Status("Indexer unavailable".into())
        );
    }

    #[test]
    fn gpui_result_shortcuts_match_list_and_grid_without_stealing_caret_keys() {
        use super::{Direction, Modifiers, ResultsKey, results_capture_key};
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let plain = Modifiers::default();
        assert!(matches!(
            results_capture_key("j", ctrl, false),
            Some(ResultsKey::Step(1))
        ));
        assert!(matches!(
            results_capture_key("k", ctrl, false),
            Some(ResultsKey::Step(-1))
        ));
        assert!(matches!(
            results_capture_key("j", ctrl, true),
            Some(ResultsKey::Grid(Direction::Down))
        ));
        assert!(matches!(
            results_capture_key("k", ctrl, true),
            Some(ResultsKey::Grid(Direction::Up))
        ));
        for grid in [false, true] {
            assert!(matches!(
                results_capture_key("home", ctrl, grid),
                Some(ResultsKey::First)
            ));
            assert!(matches!(
                results_capture_key("end", ctrl, grid),
                Some(ResultsKey::Last)
            ));
            assert!(results_capture_key("home", plain, grid).is_none());
            assert!(
                results_capture_key(
                    "left",
                    Modifiers {
                        shift: true,
                        ..plain
                    },
                    grid
                )
                .is_none()
            );
            assert!(results_capture_key("j", Modifiers { alt: true, ..ctrl }, grid).is_none());
        }
        assert!(results_capture_key("left", plain, false).is_none());
        assert!(matches!(
            results_capture_key("left", plain, true),
            Some(ResultsKey::Grid(Direction::Left))
        ));
    }

    #[test]
    fn optimistic_pin_reconciles_saved_snapshot_and_drops_rejections() {
        use super::{Duration, Instant, PendingPin, PinControl};
        let now = Instant::now();
        let actual = PinControl { target: "app".into(), pinned: false };
        let state = || {
            let (tx, saved) = crossbeam_channel::bounded(1);
            (tx, PendingPin {
                target: actual.target.clone(),
                desired: true,
                saved,
                accepted: false,
                expires: now + Duration::from_secs(2),
            })
        };
        let (tx, mut pending) = state();
        assert!(pending.keep(&actual, now));
        assert!(!pending.keep(&PinControl { target: "different".into(), pinned: false }, now));
        tx.send(true).unwrap();
        drop(tx);
        assert!(pending.keep(&actual, now));
        assert!(!pending.keep(&PinControl { pinned: true, ..actual.clone() }, now));
        assert!(!pending.keep(&actual, now + Duration::from_secs(2)));
        let (tx, mut pending) = state();
        tx.send(false).unwrap();
        assert!(!pending.keep(&actual, now));
    }

    #[test]
    fn gpui_paint_follows_only_the_validated_selected_row_before_another_sync() {
        use super::{RowsKey, reflect_highlight};
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let query = state.set_query("app");
        let mut a = row("A", "a.exe", "");
        a.result_index = Some(0);
        let mut b = row("B", "b.exe", "");
        b.result_index = Some(1);
        assert!(state.replace_rows(vec![a, b], query));
        let mut paint_key = RowsKey::from_state(&state);
        let mut painted = row_views(&state);
        let revision = state.rows_revision;
        // Pointer on A, ArrowDown to B, fresh pointer movement back to A.
        for (next, expected) in [(1, [false, true]), (0, [true, false])] {
            assert_eq!(state.highlight_gpui_row(revision, next, "app"), Some(true));
            assert!(reflect_highlight(&mut paint_key, &mut painted, next));
            assert!(!reflect_highlight(&mut paint_key, &mut painted, next));
            assert_eq!([painted[0].selected, painted[1].selected], expected);
            assert_eq!(paint_key.selected, state.selected);
            assert_eq!(
                state.select_gpui_row(revision, state.selected, "app").unwrap().result_index,
                Some(next)
            );
        }
    }

    #[test]
    fn gpui_virtual_scrollbar_uses_renderer_heights_for_each_band() {
        use super::{OverlayRowRole::*, result_band_height};
        assert_eq!(result_band_height(true, Item, true, true), 100.0);
        assert_eq!(result_band_height(false, Header, true, true), 22.0);
        assert_eq!(result_band_height(false, Status, false, true), 32.0);
        assert_eq!(result_band_height(false, Calculator, false, true), 64.0);
        assert_eq!(result_band_height(false, Calculator, false, false), 48.0);
        assert_eq!(result_band_height(false, Item, false, true), 48.0);
    }

    #[test]
    fn gpui_highlight_targets_fresh_selectable_rows_without_activating() {
        let mut state = ShimState {
            visible: true,
            ..Default::default()
        };
        let source = state.set_query("a");
        let mut heading = row("Apps", "", "");
        heading.role = OverlayRowRole::Header;
        let mut status = row("Loading", "", "");
        status.role = OverlayRowRole::Status;
        let mut first = row("Alpha", "alpha.exe", "");
        first.result_index = Some(8);
        let mut second = row("Another", "another.exe", "");
        second.result_index = Some(12);
        assert!(state.replace_rows(&[first.clone(), heading, second.clone(), status], source));

        let revision = state.rows_revision;
        assert_eq!(state.highlight_gpui_row(revision, 1, "a"), None);
        assert_eq!(state.highlight_gpui_row(revision, 3, "a"), None);
        assert_eq!(state.selected, 0);
        assert_eq!(state.highlight_gpui_row(revision, 2, "a"), Some(true));
        assert_eq!(state.highlight_gpui_row(revision, 2, "a"), Some(false));
        assert_eq!(state.selected, 2);
        // Submit/Enter resolves the new highlight, not the previous item.
        assert_eq!(
            state
                .select_gpui_row(revision, state.selected, "a")
                .unwrap()
                .result_index,
            Some(12)
        );

        let source = state.set_query("an");
        assert_eq!(state.highlight_gpui_row(revision, 0, "an"), None);
        assert!(state.replace_rows(&[second, first], source));
        assert_eq!(state.highlight_gpui_row(revision, 1, "an"), None);
        assert_eq!(
            state.highlight_gpui_row(state.rows_revision, 1, "an"),
            Some(true)
        );
        assert_eq!(
            state
                .select_gpui_row(state.rows_revision, 1, "an")
                .unwrap()
                .result_index,
            Some(8)
        );
    }

    #[test]
    fn gpui_activation_rejects_reordered_results_and_preserves_selection() {
        let mut state = ShimState {
            visible: true,
            query: "app".into(),
            ..ShimState::default()
        };
        let first = row("Alpha", "alpha.exe", "");
        let second = row("Beta", "beta.exe", "");
        state.replace_rows(vec![first.clone(), second.clone()], state.query_revision);
        let painted_revision = state.rows_revision;
        state.replace_rows(vec![second, first], state.query_revision);
        state.selected = 1;

        assert!(state.select_gpui_row(painted_revision, 0, "app").is_none());
        assert_eq!(state.selected, 1);
        assert!(
            state
                .select_gpui_row(state.rows_revision, 0, "app")
                .is_some()
        );
        assert_eq!(state.rows[state.selected].path, "beta.exe");
    }

    #[test]
    fn gpui_activation_rejects_new_query_hidden_panel_and_non_action_rows() {
        let mut state = ShimState {
            visible: true,
            query: "new".into(),
            ..ShimState::default()
        };
        let mut header = row("Apps", "", "");
        header.role = OverlayRowRole::Header;
        state.replace_rows(vec![row("App", "app.exe", ""), header], state.query_revision);
        let revision = state.rows_revision;
        assert!(state.select_gpui_row(revision, 0, "old").is_none());
        assert!(state.select_gpui_row(revision, 1, "new").is_none());
        assert!(state.select_gpui_row(revision, 2, "new").is_none());
        state.visible = false;
        assert!(state.select_gpui_row(revision, 0, "new").is_none());
        state.clear_rows();
        state.visible = true;
        state.replace_rows(vec![row("App", "app.exe", "")], state.query_revision);
        assert!(state.select_gpui_row(revision, 0, "new").is_none());
    }

    #[test]
    fn gpui_activation_keeps_clipboard_identity_with_empty_query() {
        let mut state = ShimState {
            visible: true,
            ..ShimState::default()
        };
        let mut clip = row("Clip", "clipboard-id", "");
        clip.role = OverlayRowRole::ClipboardHistory;
        state.replace_rows(vec![clip], state.query_revision);
        let target = state.select_gpui_row(state.rows_revision, 0, "").unwrap();
        assert_eq!(target.role, OverlayRowRole::ClipboardHistory);
        assert_eq!(target.clipboard_entry.as_deref(), Some("clipboard-id"));
    }

    #[test]
    fn gpui_result_pin_uses_canonical_path_without_selecting_or_launching() {
        let first = row("Same name", "Publisher", r"C:\a\same.lnk");
        let second = row("Same name", "Publisher", r"C:\b\same.lnk");
        let mut state = ShimState {
            visible: true,
            query: "same".into(),
            selected: 1,
            ..Default::default()
        };
        state.replace_rows(vec![first.clone(), second.clone()], state.query_revision);
        state.quick_launch_items.push(QuickLaunchItem {
            title: "Same name".into(),
            kind: "app".into(),
            path: "c:/a/same.lnk".into(),
            subtitle: String::new(),
            icon_path: String::new(),
            is_pinned: true,
        });
        let view = row_views(&state);
        let first_pin = view[0].pin.as_ref().unwrap();
        assert!(first_pin.pinned);
        assert!(!view[1].pin.as_ref().unwrap().pinned);
        assert_eq!(first_pin.target.as_ref(), r"C:\a\same.lnk");
        let revision = state.rows_revision;
        assert!(state.gpui_result_pin_is_current(revision, 0, "same", &first_pin.target));
        assert_eq!(state.selected, 1);
        assert!(!state.gpui_result_pin_is_current(revision, 0, "new query", &first_pin.target));
        state.replace_rows(vec![second, first], state.query_revision);
        assert!(!state.gpui_result_pin_is_current(revision, 0, "same", &first_pin.target));
        assert!(!state.gpui_result_pin_is_current(
            state.rows_revision,
            0,
            "same",
            &first_pin.target
        ));
        state.visible = false;
        assert!(!state.gpui_result_pin_is_current(
            state.rows_revision,
            1,
            "same",
            &first_pin.target
        ));
    }

    #[test]
    fn gpui_result_pin_matches_web_url_and_excludes_dedicated_rows() {
        let mut web = row("Open site", "Title, not a URL", "image.png");
        web.kind = "action".into();
        web.url = Some("https://Example.com".into());
        let mut file = row("Document", "A file", r"C:\doc.txt");
        file.kind = "file".into();
        file.url = Some("https://example.com/".into());
        let mut clipboard = row("Clip", "Clipboard", "thumbnail");
        clipboard.role = OverlayRowRole::ClipboardHistory;
        let mut state = ShimState {
            query: "example".into(),
            ..Default::default()
        };
        state.replace_rows(vec![web, file, clipboard], state.query_revision);
        state.quick_launch_items.push(QuickLaunchItem {
            title: "Example".into(),
            kind: "bookmark".into(),
            path: "https://example.com/".into(),
            subtitle: String::new(),
            icon_path: String::new(),
            is_pinned: true,
        });
        let views = row_views(&state);
        assert!(views[0].pin.as_ref().unwrap().pinned);
        assert!(views[1].pin.is_none());
        assert!(views[2].pin.is_none());
        state.bento_view = true;
        assert!(row_views(&state).iter().all(|row| row.pin.is_none()));
    }

    #[test]
    fn gpui_quick_launch_pin_rejects_replaced_idle_items() {
        let mut idle = row("App", "Publisher", "app.lnk");
        idle.role = OverlayRowRole::QuickLaunch;
        idle.result_index = Some(0);
        let item = QuickLaunchItem {
            title: idle.title.clone(),
            kind: idle.kind.clone(),
            path: r"C:\app.lnk".into(),
            subtitle: String::new(),
            icon_path: idle.icon_path.clone(),
            is_pinned: false,
        };
        let mut state = ShimState {
            visible: true,
            quick_launch_items: vec![item],
            ..Default::default()
        };
        state.replace_rows(vec![idle], state.query_revision);
        assert_eq!(state.gpui_pin_target(0), Some(r"C:\app.lnk"));
        state.quick_launch_items[0].path = r"D:\same-title-and-icon.lnk".into();
        state.quick_launch_revision += 1;
        assert!(state.gpui_pin_target(0).is_none());
    }

    #[test]
    fn gpui_rows_take_thumbnail_bytes_not_data_uris() {
        let mut clip = row("", "clip-1", "");
        clip.role = OverlayRowRole::ClipboardHistory;
        clip.clipboard_thumbnail = Some(Arc::new(super::super::model::ClipboardThumbnail::new(vec![1, 2, 3])));
        let mut state = ShimState::default();
        state.rows = vec![row("Notepad", "C:\\notepad.exe", "C:\\notepad.exe"), clip];
        state.selected = 1;

        let views = row_views(&state);
        assert_eq!(views.len(), 2);
        assert!(views[0].thumbnail.is_none());
        assert_eq!(views[0].icon_path, "C:\\notepad.exe");
        assert!(views[1].selected);
        let thumb = views[1].thumbnail.as_ref().expect("thumbnail carried");
        assert_eq!(
            &thumb.png[..],
            &[1, 2, 3],
            "the PNG bytes, not the data URI"
        );
        assert_eq!(thumb.key, "clip-1");

        let mut other = views[1].clone();
        other.thumbnail.as_mut().unwrap().png = Arc::from(&[1u8, 2, 3][..]);
        assert!(views[1] == other);
        // A replacement can have the same entry id and byte count.
        other.thumbnail.as_mut().unwrap().png = Arc::from(&[9u8, 2, 3][..]);
        assert!(views[1] != other);
    }

    #[test]
    fn gpui_rows_fall_back_to_quick_launch() {
        let mut state = ShimState::default();
        state.quick_launch_visible = true;
        state.quick_launch_items = vec![QuickLaunchItem {
            kind: "app".to_string(),
            title: "Terminal".to_string(),
            path: "wt.exe".to_string(),
            subtitle: "App".to_string(),
            icon_path: "C:\\wt.exe".to_string(),
            is_pinned: true,
        }];
        let views = row_views(&state);
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].role, OverlayRowRole::QuickLaunch);
        assert_eq!(views[0].icon_path, "C:\\wt.exe");
        assert!(views[0].selected);
    }

    #[test]
    fn gpui_icon_loads_one_batch_at_a_time() {
        let now = Instant::now();
        let mut loads = IconLoads::default();
        let batch = loads.plan(["a", "", "b", "a"], now);
        assert_eq!(batch, vec!["a", "b"], "row order, no blanks, no repeats");
        assert!(
            loads.plan(["c"], now).is_empty(),
            "nothing while a batch runs"
        );

        loads.finish(["b"], now);
        // The miss waits; the rest is planned.
        assert_eq!(loads.plan(["b", "c"], now), vec!["c"]);
        loads.finish(std::iter::empty(), now);
        assert!(
            loads
                .plan(["b"], now + Duration::from_millis(10))
                .is_empty()
        );
        // After the retry window the miss is asked for again.
        assert_eq!(loads.plan(["b"], now + ICON_MISS_RETRY), vec!["b"]);
        assert!(loads.missing.contains_key("b"), "keep the fallback visible during retry");
    }

    #[test]
    fn gpui_icon_loads_cap_the_batch() {
        let paths: Vec<String> = (0..ICON_LOAD_BATCH + 5).map(|i| format!("p{i}")).collect();
        let mut loads = IconLoads::default();
        let batch = loads.plan(paths.iter().map(String::as_str), Instant::now());
        assert_eq!(batch.len(), ICON_LOAD_BATCH);
        assert_eq!(batch[0], "p0");
        // An empty plan does not leave a phantom batch in flight.
        let mut idle = IconLoads::default();
        assert!(idle.plan(std::iter::empty(), Instant::now()).is_empty());
        assert!(!idle.in_flight);
    }

    #[test]
    fn gpui_prune_follows_the_cache() {
        let bytes = Arc::new(vec![0]);
        let replacement = Arc::new(vec![1]);
        let mut icons = HashMap::from([
            ("kept".to_string(), CachedIcon::new(&bytes, None)),
            ("gone".to_string(), CachedIcon::new(&bytes, None)),
            ("replaced".to_string(), CachedIcon::new(&bytes, None)),
        ]);
        let dropped = prune_icons(&mut icons, |path| match path {
            "kept" => Some((bytes.clone(), None)),
            "replaced" => Some((replacement.clone(), None)),
            _ => None,
        });
        assert_eq!(dropped.len(), 2);
        assert_eq!(icons.len(), 1);
        assert!(icons.contains_key("kept"));
        assert!(prune_icons(&mut icons, |_| Some((bytes.clone(), None))).is_empty());
    }

    #[test]
    fn gpui_compact_pins_follow_webview_filter_and_allow_more_than_one_page() {
        use super::{QuickLaunchItem, compact_pins, pin_page_size, pin_window, reveal_pin};

        let items: Vec<_> = (0..12)
            .map(|index| QuickLaunchItem {
                title: format!("App {index}"),
                path: if index == 2 {
                    String::new()
                } else {
                    format!("app-{index}")
                },
                kind: "app".into(),
                subtitle: String::new(),
                icon_path: String::new(),
                is_pinned: index != 1,
            })
            .collect();
        let pins: Vec<_> = compact_pins(&items).collect();
        assert_eq!(pins.len(), 10);
        assert_eq!(pins[0].path, "app-0");
        assert_eq!(pins[1].path, "app-3");
        assert_eq!(pins.last().unwrap().path, "app-11");
        let size = pin_page_size(760.0, pins.len());
        assert_eq!(size, 6);
        assert_eq!(pin_window(size, pins.len(), 0), 0..6);
        assert_eq!(pin_window(size, pins.len(), 3), 3..9);
        assert_eq!(pin_window(size, pins.len(), 6), 4..10);
        assert_eq!(reveal_pin(size, pins.len(), 0, 6), 1);
        assert_eq!(reveal_pin(size, pins.len(), 4, 2), 2);
        assert_eq!(pin_window(size, 0, 6), 0..0);
        assert_eq!(pin_page_size(760.0, 7), 7);
        assert_eq!(pin_page_size(100.0, pins.len()), 1);
    }

    #[test]
    fn gpui_pin_windows_keep_whole_icons_and_reach_the_end() {
        use super::{PIN_GAP, PIN_NAV_STEP, PIN_NAV_WIDTH, PIN_SIZE, pin_page_size, pin_window};

        for width in [360.0, 560.0, 760.0, 1000.0] {
            for count in 1..32 {
                let capacity = pin_page_size(width, count);
                let end = count.saturating_sub(capacity);
                let visible = pin_window(capacity, count, usize::MAX);
                assert_eq!(visible.start, end);
                assert_eq!(visible.end, count);
                let strip_width = visible.len() as f32 * (PIN_SIZE + PIN_GAP) - PIN_GAP;
                let arrows = if count > capacity {
                    2.0 * PIN_NAV_WIDTH
                } else {
                    0.0
                };
                assert!(strip_width + arrows <= (width - 34.0) * 0.4);
                let mut first = 0;
                while first < end {
                    let next = (first + PIN_NAV_STEP.min(capacity)).min(end);
                    assert!(next > first && next <= first + capacity);
                    first = next;
                }
                assert_eq!(pin_window(capacity, count, first).end, count);
            }
        }
    }

    #[test]
    fn gpui_keyboard_selection_skips_headers_and_status_rows() {
        use super::{selectable, step_selection};
        use crate::overlay::model::OverlayRowRole::*;

        let indices: Vec<_> = [Header, Item, Status, Item]
            .into_iter()
            .enumerate()
            .filter_map(|(index, role)| selectable(role).then_some(index))
            .collect();
        assert_eq!(step_selection(&indices, Some(0), 1), Some(1));
        assert_eq!(step_selection(&indices, Some(1), 1), Some(3));
        assert_eq!(step_selection(&indices, Some(3), 1), Some(3));
        assert_eq!(step_selection(&indices, Some(3), -1), Some(1));
        assert_eq!(step_selection(&[], None, 1), None);
    }

    #[test]
    fn tab_rules_match_the_page() {
        use super::tab_matches_row;
        use crate::overlay::gpui_host::Tab;
        use crate::overlay::model::OverlayRowRole::*;

        assert!(tab_matches_row(Tab::All, Item, "file"));
        // Headers only in All, status lines always.
        assert!(!tab_matches_row(Tab::Files, Header, ""));
        assert!(tab_matches_row(Tab::Files, Status, ""));
        // Kind filters.
        assert!(tab_matches_row(Tab::Apps, Item, "app"));
        assert!(!tab_matches_row(Tab::Apps, Item, "file"));
        assert!(tab_matches_row(Tab::Files, Item, "file"));
        assert!(!tab_matches_row(Tab::Folders, Item, "file"));
        assert!(tab_matches_row(Tab::Folders, Item, "folder"));
        // Quick Launch and Show all apps count as apps whatever their kind.
        assert!(tab_matches_row(Tab::Apps, QuickLaunch, "folder"));
        assert!(tab_matches_row(Tab::Apps, ShowAllApps, ""));
        // Files and Folders filter by kind, even for Quick Launch rows.
        assert!(tab_matches_row(Tab::Files, QuickLaunch, "file"));
        assert!(!tab_matches_row(Tab::Files, QuickLaunch, "folder"));
    }
}
