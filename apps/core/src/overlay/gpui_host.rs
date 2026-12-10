//! GPUI panel spike for the migration (#528).
//!
//! Opens a GPUI window with the overlay's Win32 styling on a secondary thread,
//! beside the existing WebView2 panel. Nothing is replaced yet: the feature is
//! off by default and only runs when `NEX_GPUI_SPIKE` is set, so the tao event
//! loop and the glass presenter keep working unchanged.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use gpui::{
    AnyElement, App, Application, Bounds, Context, Entity, Focusable, ImageFormat, ImageSource,
    IntoElement, KeyDownEvent, Render, ScrollStrategy, SharedString, StatefulInteractiveElement,
    TitlebarOptions, UniformListScrollHandle, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, img, prelude::*, px, size, uniform_list,
};
use raw_window_handle::HasWindowHandle;

use super::gpui_theme::{Theme, ThemeMode};
use super::gpui_widgets::{SearchInput, result_row_with_icon};
use super::icons::IconCache;
use super::model::{OverlayEvent, OverlayRowRole, ShimState};

#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::RECT;
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWLP_HWNDPARENT, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNA,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

/// The GPUI window's HWND, published once the window exists.
static SPIKE_HWND: AtomicIsize = AtomicIsize::new(0);
/// The WebView2 panel HWND, used to mirror its position and size.
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, PartialEq, Eq)]
struct RowView {
    title: String,
    subtitle: String,
    selected: bool,
    icon_path: String,
    role: OverlayRowRole,
    kind: String,
    /// A clipboard image's thumbnail as PNG bytes (CIQ-360). Never a data
    /// URI: nothing on the GPUI side decodes base64.
    thumbnail: Option<Thumbnail>,
}

/// Thumbnail bytes plus a key that names them. Rows are compared on every
/// poll tick, so equality goes by the key rather than by the image bytes.
#[derive(Clone)]
struct Thumbnail {
    key: String,
    png: Arc<[u8]>,
}

impl PartialEq for Thumbnail {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Thumbnail {}

/// The rows the view shows for a host snapshot: the result list, or the
/// Quick Launch items when the list is empty, as the page does.
fn row_views(state: &ShimState) -> Vec<RowView> {
    if state.rows.is_empty() && state.quick_launch_visible {
        return state
            .quick_launch_items
            .iter()
            .enumerate()
            .map(|(index, item)| RowView {
                title: item.title.clone(),
                subtitle: item.subtitle.clone(),
                selected: index == state.selected,
                icon_path: item.icon_path.clone(),
                role: OverlayRowRole::QuickLaunch,
                kind: item.kind.clone(),
                thumbnail: None,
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
            selected: index == state.selected,
            icon_path: row.icon_path.clone(),
            role: row.role,
            kind: row.kind.clone(),
            thumbnail: row.clipboard_thumbnail_png.as_ref().map(|png| Thumbnail {
                // The entry id plus the size: a re-captured image under the
                // same id still gets a fresh GPUI image.
                key: format!("{}:{}", row.path, png.len()),
                png: png.clone(),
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
        self.missing
            .retain(|_, at| now.saturating_duration_since(*at) < ICON_MISS_RETRY);
        let mut seen = HashSet::new();
        let batch: Vec<String> = cold
            .into_iter()
            .filter(|path| !path.is_empty())
            .filter(|path| !self.missing.contains_key(*path))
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

/// Drop the images the icon cache no longer holds and return them, so the
/// caller can release GPUI's decoded copy as well.
fn prune_icons(
    icons: &mut HashMap<String, Arc<gpui::Image>>,
    holds: impl Fn(&str) -> bool,
) -> Vec<Arc<gpui::Image>> {
    let gone: Vec<String> = icons.keys().filter(|path| !holds(path)).cloned().collect();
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

fn accept_host_query(host: &str, field: &str) -> bool {
    if host == field {
        return false;
    }
    // An empty host query is always a reset (Escape, view change).
    if host.is_empty() {
        return true;
    }
    // While typing, the host lags one keystroke behind the field. Catching up
    // must never rewind what the user already typed.
    !field.starts_with(host)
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

struct PanelSpike {
    theme: Theme,
    search: Entity<SearchInput>,
    state: Arc<Mutex<ShimState>>,
    icon_cache: Arc<IconCache>,
    icons: HashMap<String, Arc<gpui::Image>>,
    /// Last `IconCache::removal_epoch` seen; a change means the cache let
    /// icons go and `icons` must follow.
    icon_epoch: u64,
    icon_loads: IconLoads,
    /// Clipboard thumbnails by `Thumbnail::key`, for the rows on screen.
    thumbnails: HashMap<String, Arc<gpui::Image>>,
    rows: Vec<RowView>,
    query: String,
    synced_once: bool,
    events: Sender<OverlayEvent>,
    scroll: UniformListScrollHandle,
    active_tab: Tab,
}

impl PanelSpike {
    fn new(
        theme: Theme,
        search: Entity<SearchInput>,
        state: Arc<Mutex<ShimState>>,
        icon_cache: Arc<IconCache>,
        events: Sender<OverlayEvent>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The host owns the snapshot; this view mirrors it. A 16 ms poll is
        // the cheapest correct bridge while the push channel is still JSON.
        // shortcut: polling, replace with an event channel when the host
        // learns to push into GPUI.
        cx.spawn(async move |this, cx| {
            loop {
                // Frame cadence: the mirror is the panel's only renderer in
                // compare mode, so 16 ms keeps state changes within one frame.
                cx.background_executor().timer(Duration::from_millis(16)).await;
                #[cfg(target_os = "windows")]
                mirror_panel_rect();
                let updated = this.update(cx, |this, cx| {
                    let (rows, query, placeholder_hint) = {
                        let state = this.state.lock().unwrap_or_else(|error| error.into_inner());
                        (
                            row_views(&state),
                            state.query.clone(),
                            state.placeholder_hint.clone(),
                        )
                    };
                    this.sync_icons(&rows, cx);
                    this.sync_thumbnails(&rows, cx);
                    if !this.synced_once {
                        this.synced_once = true;
                        crate::logging::info(&format!(
                            "[gpui] first host sync: {} rows, {} icons, query {:?}",
                            rows.len(),
                            this.icons.len(),
                            query
                        ));
                    }
                    let (field, pending) = {
                        let input = this.search.read(cx);
                        (
                            input.content().to_string(),
                            input.pending_echo().map(|pending| pending.to_string()),
                        )
                    };
                    if pending.as_deref() == Some(query.as_str()) {
                        // The host caught up with what we sent; nothing to sync.
                        this.search.update(cx, |input, _cx| input.clear_pending_echo());
                    } else if pending.is_none() {
                        // shortcut: a host reset that races an un-echoed
                        // keystroke is ignored; the next keystroke recovers.
                        if query.is_empty() {
                            if !field.is_empty() {
                                this.search.update(cx, |input, cx| input.set_content("", cx));
                            }
                        } else if accept_host_query(&query, &field) {
                            this.search.update(cx, |input, cx| input.set_content(&query, cx));
                        }
                    }
                    let placeholder = placeholder_hint
                        .unwrap_or_else(|| "Type to search, Tab to chat".to_string());
                    this.search
                        .update(cx, |input, cx| input.set_placeholder(placeholder.into(), cx));
                    if rows != this.rows || query != this.query {
                        let count_changed = rows.len() != this.rows.len();
                        let query_changed = query != this.query;
                        this.rows = rows;
                        this.query = query;
                        if count_changed {
                            crate::logging::info(&format!(
                                "[gpui] rows synced from host: {}",
                                this.rows.len()
                            ));
                        }
                        if query_changed {
                            crate::logging::info(&format!(
                                "[gpui] query mirrored: {:?}",
                                this.query
                            ));
                        }
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            theme,
            search,
            state,
            icon_epoch: icon_cache.removal_epoch(),
            icon_cache,
            icons: HashMap::new(),
            icon_loads: IconLoads::default(),
            thumbnails: HashMap::new(),
            rows: Vec::new(),
            query: String::new(),
            synced_once: false,
            events,
            scroll: UniformListScrollHandle::new(),
            active_tab: Tab::All,
        }
    }

    /// Keep `icons` in step with the shared cache: drop what it let go, take
    /// warm entries from memory, and send the rest to a background load. The
    /// foreground never touches the disk or the shell (CIQ-360).
    fn sync_icons(&mut self, rows: &[RowView], cx: &mut Context<Self>) {
        let epoch = self.icon_cache.removal_epoch();
        if epoch != self.icon_epoch {
            self.icon_epoch = epoch;
            let cache = self.icon_cache.clone();
            let dropped = prune_icons(&mut self.icons, |path| cache.holds(path));
            if !dropped.is_empty() {
                crate::logging::info(&format!(
                    "[gpui] icons released with the cache: {} (kept {})",
                    dropped.len(),
                    self.icons.len()
                ));
            }
            for image in dropped {
                image.remove_asset(cx);
            }
        }
        let mut cold = Vec::new();
        for row in rows {
            if row.icon_path.is_empty() || self.icons.contains_key(&row.icon_path) {
                continue;
            }
            match self.icon_cache.png_bytes_cached(&row.icon_path) {
                Some(bytes) => {
                    let image = gpui::Image::from_bytes(ImageFormat::Png, bytes.as_ref().clone());
                    self.icons.insert(row.icon_path.clone(), Arc::new(image));
                }
                None => cold.push(row.icon_path.as_str()),
            }
        }
        let batch = self.icon_loads.plan(cold, Instant::now());
        if batch.is_empty() {
            return;
        }
        let cache = self.icon_cache.clone();
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let loaded = cx
                .background_executor()
                .spawn(async move { cache.load_batch_off_thread(&batch) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let requested = loaded.len();
                let mut misses = Vec::new();
                for (path, bytes) in loaded {
                    match bytes {
                        Some(bytes) => {
                            let image =
                                gpui::Image::from_bytes(ImageFormat::Png, bytes.as_ref().clone());
                            this.icons.insert(path, Arc::new(image));
                        }
                        None => misses.push(path),
                    }
                }
                this.icon_loads
                    .finish(misses.iter().map(String::as_str), Instant::now());
                crate::logging::info(&format!(
                    "[gpui] icon preload: {} of {requested} loaded off-thread in {:?}",
                    requested - misses.len(),
                    started.elapsed()
                ));
                cx.notify();
            });
        })
        .detach();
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
            if let Some(image) = self.thumbnails.remove(&key) {
                image.remove_asset(cx);
            }
        }
        for thumb in rows.iter().filter_map(|row| row.thumbnail.as_ref()) {
            if !self.thumbnails.contains_key(&thumb.key) {
                let image = gpui::Image::from_bytes(ImageFormat::Png, thumb.png.to_vec());
                self.thumbnails.insert(thumb.key.clone(), Arc::new(image));
            }
        }
    }

    fn move_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            return;
        }
        let current = self.selected_index();
        let position = visible.iter().position(|&index| index == current).unwrap_or(0);
        let next = (position as i32 + delta).clamp(0, visible.len() as i32 - 1) as usize;
        self.set_selected(visible[next]);
        crate::logging::info(&format!("[gpui] selection {next}/{}", visible.len()));
        // shortcut: top-aligns the selection; GPUI 0.2.2 has no
        // nearest-item strategy, so refine once viewport state is exposed.
        self.scroll.scroll_to_item(next, ScrollStrategy::Top);
        cx.notify();
    }

    fn selected_index(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.selected)
            .unwrap_or(0)
    }

    fn set_selected(&self, index: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.selected = index;
        }
    }

    /// Same rule as the page's `tabMatches`: headers only in All, status lines
    /// always, otherwise filter by row kind and the Quick Launch roles.
    fn tab_matches(&self, row: &RowView) -> bool {
        tab_matches_row(self.active_tab, row.role, &row.kind)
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
        let visible = self.visible_indices();
        if !visible.contains(&self.selected_index()) {
            let next = visible.first().copied().unwrap_or(0);
            self.set_selected(next);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn render_result(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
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
                    .and_then(|thumb| self.thumbnails.get(&thumb.key));
                let icon = match thumbnail {
                    // A thumbnail fills the icon slot; an app icon sits in it.
                    Some(image) => Some(
                        img(ImageSource::Image(image.clone()))
                            .size(px(28.0))
                            .rounded(self.theme.r_sm)
                            .into_any_element(),
                    ),
                    None => self.icons.get(&row.icon_path).map(|image| {
                        img(ImageSource::Image(image.clone()))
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
                let element = result_row_with_icon(
                    self.theme,
                    row.selected,
                    title,
                    (!row.subtitle.is_empty()).then_some(SharedString::from(row.subtitle.clone())),
                    None,
                    icon,
                );
                div()
                    .id(index)
                    .on_click(cx.listener(
                        move |this, _: &gpui::ClickEvent, _window, _cx| {
                            this.set_selected(index);
                            let _ = this.events.send(OverlayEvent::Submit);
                        },
                    ))
                    .child(element)
                    .into_any_element()
            }
        }
    }
}

impl Render for PanelSpike {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let visible = self.visible_indices();
        let row_count = visible.len();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(theme.pad_x)
            .rounded(theme.r_xl)
            .border_1()
            .bg(theme.bg_raised)
            .border_color(theme.border)
            .text_color(theme.text)
            .on_key_down(cx.listener(
                |this, event: &KeyDownEvent, _window, cx| {
                    match event.keystroke.key.as_str() {
                        "up" => this.move_selection(-1, cx),
                        "down" => this.move_selection(1, cx),
                        "enter" => {
                            let _ = this.events.send(OverlayEvent::Submit);
                        }
                        "escape" => {
                            this.search.update(cx, |input, cx| input.clear(cx));
                            let _ = this.events.send(OverlayEvent::Escape);
                        }
                        _ => {}
                    }
                },
            ))
            .child(self.search.clone())
            // Same tabs as the page; filtering follows `tabMatches`.
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .children(Tab::ALL.map(|tab| {
                        let active = tab == self.active_tab;
                        div()
                            .id(tab.label())
                            .px(px(8.0))
                            .py(px(1.0))
                            .rounded(theme.r_sm)
                            .text_xs()
                            .text_color(if active { theme.text } else { theme.text_faint })
                            .bg(if active { theme.sel } else { theme.bg })
                            .hover(move |style| style.bg(theme.hover))
                            .child(tab.label())
                            .on_click(cx.listener(
                                move |this, _: &gpui::ClickEvent, _window, cx| {
                                    this.set_tab(tab, cx)
                                },
                            ))
                    })),
            )
            .child(if row_count == 0 {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(theme.text_faint)
                    .child("No results")
                    .into_any_element()
            } else {
                uniform_list("results", row_count, cx.processor(
                    move |this: &mut PanelSpike,
                          range: std::ops::Range<usize>,
                          _window,
                          cx| {
                        range
                            .filter_map(|ix| {
                                visible.get(ix).map(|&row| this.render_result(row, cx))
                            })
                            .collect::<Vec<_>>()
                    },
                ))
                .track_scroll(self.scroll.clone())
                .flex_1()
                .into_any_element()
            })
    }
}

/// Starts the GPUI panel window on its own thread. Called from the overlay host
/// once the tao window exists, so both event loops coexist in one process.
pub(crate) fn spawn(
    panel_hwnd: isize,
    state: Arc<Mutex<ShimState>>,
    icon_cache: Arc<IconCache>,
    event_tx: Sender<OverlayEvent>,
) {
    PANEL_HWND.store(panel_hwnd, Ordering::SeqCst);
    std::thread::spawn(move || {
        let started = Instant::now();
        // Same theme the real panel uses: the system setting, with an env
        // override for side-by-side comparison.
        let mode = match std::env::var("NEX_GPUI_SPIKE_THEME").ok().as_deref() {
            Some("light") => ThemeMode::Light,
            Some("dark") => ThemeMode::Dark,
            _ => match crate::overlay::platform::detect_system_theme() {
                crate::overlay::model::Theme::Light => ThemeMode::Light,
                crate::overlay::model::Theme::Dark => ThemeMode::Dark,
            },
        };
        let theme = Theme::for_mode(mode);
        Application::new().run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(760.), px(420.)), cx);
            let window = match cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    kind: WindowKind::PopUp,
                    titlebar: Some(TitlebarOptions {
                        title: Some("Nex GPUI spike".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    window_background: WindowBackgroundAppearance::Transparent,
                    // Never steal focus from the real panel.
                    focus: false,
                    ..Default::default()
                },
                |window, cx| {
                    let events = event_tx.clone();
                    let search = cx.new(|cx| {
                        SearchInput::new(
                            theme,
                            "Type to search, Tab to chat",
                            Some(event_tx),
                            cx,
                        )
                    });
                    let focus = search.read(cx).focus_handle(cx);
                    window.focus(&focus);
                    cx.new(move |cx| {
                        PanelSpike::new(theme, search, state, icon_cache, events, cx)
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
                apply_panel_styles(hwnd as _);
                SPIKE_HWND.store(hwnd, Ordering::SeqCst);
                // Match the panel: start hidden, shown by the show path.
                unsafe { ShowWindow(hwnd as _, SW_HIDE) };
            }
            crate::logging::info(&format!(
                "[gpui] panel spike window up in {:?} (hwnd={hwnd})",
                started.elapsed()
            ));
        });
    });
}

/// Mirrors the panel's rect on every poll tick: the panel grows and shrinks
/// as the query changes, and a GPUI window stuck at the show-time height has
/// no room to render the result list.
#[cfg(target_os = "windows")]
fn mirror_panel_rect() {
    use std::sync::Mutex;
    static LAST: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);

    let spike = SPIKE_HWND.load(Ordering::SeqCst);
    let panel = PANEL_HWND.load(Ordering::SeqCst);
    if spike == 0 || panel == 0 {
        return;
    }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(panel as _, &mut rect) } == 0 {
        return;
    }
    let current = (
        rect.left,
        rect.top,
        rect.right - rect.left,
        // Compare mode inspects the GPUI UI, so keep the full panel height
        // even while the real overlay is compact or hidden.
        if only_mode() {
            (rect.bottom - rect.top).max(426)
        } else {
            rect.bottom - rect.top
        },
    );
    let mut last = LAST.lock().unwrap_or_else(|error| error.into_inner());
    if *last == Some(current) {
        return;
    }
    *last = Some(current);
    unsafe {
        SetWindowPos(
            spike as _,
            HWND_TOPMOST,
            current.0,
            current.1,
            current.2,
            current.3,
            SWP_NOACTIVATE,
        );
    }
}

/// Mirrors the panel's visibility: hides with it, and on show moves over the
/// panel's rect and raises above it.
pub(crate) fn set_visible(visible: bool) {
    let spike = SPIKE_HWND.load(Ordering::SeqCst);
    if spike == 0 {
        return;
    }
    #[cfg(target_os = "windows")]
    unsafe {
        if !visible {
            ShowWindow(spike as _, SW_HIDE);
            crate::logging::info("[gpui] panel spike hidden");
            return;
        }
        let panel = PANEL_HWND.load(Ordering::SeqCst);
        let mut rect = RECT::default();
        if panel != 0 && GetWindowRect(panel as _, &mut rect) != 0 {
            let ok = SetWindowPos(
                spike as _,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if interactive_mode() {
                SetForegroundWindow(spike as _);
            }
            if only_mode() {
                // The WebView focus work runs after this hook, and the delayed
                // FocusReassert at +250 ms after that. Take the foreground back
                // once both have settled.
                std::thread::spawn(move || {
                    // After the panel's own show-time foreground work and its
                    // +250 ms FocusReassert, so this is the last word.
                    std::thread::sleep(std::time::Duration::from_millis(700));
                    force_foreground(spike);
                });
            }
            crate::logging::info(&format!(
                "[gpui] panel spike shown over panel rect {},{},{}x{} ok={ok}",
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top
            ));
        } else {
            ShowWindow(spike as _, SW_SHOWNA);
            crate::logging::info("[gpui] panel spike shown (no panel rect)");
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = visible;
}

/// Takes the foreground even when Windows' foreground lock says no, by
/// attaching to the current foreground thread first. Same idea as the app's
/// `request_foreground`.
#[cfg(target_os = "windows")]
fn force_foreground(hwnd: isize) {
    unsafe {
        let foreground = GetForegroundWindow();
        let foreground_thread = GetWindowThreadProcessId(foreground, std::ptr::null_mut());
        let current_thread = GetCurrentThreadId();
        if foreground_thread != 0 && foreground_thread != current_thread {
            AttachThreadInput(foreground_thread, current_thread, 1);
            SetForegroundWindow(hwnd as _);
            AttachThreadInput(foreground_thread, current_thread, 0);
        } else {
            SetForegroundWindow(hwnd as _);
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_panel_styles(hwnd: windows_sys::Win32::Foundation::HWND) {    let interactive = interactive_mode();
    unsafe {
        // Own it: an owned window always stays above its owner, so the panel
        // can re-assert topmost without burying the GPUI surface.
        let panel = PANEL_HWND.load(Ordering::SeqCst);
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, panel);
        let mut ex_style = WS_EX_TOOLWINDOW as isize | WS_EX_TOPMOST as isize;
        if !interactive {
            // Placeholder only: click-through and never activating, so the
            // WebView panel underneath keeps owning mouse and focus until
            // GPUI actually replaces it.
            ex_style |= WS_EX_TRANSPARENT as isize | WS_EX_NOACTIVATE as isize;
        }
        let previous = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
        let topmost = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        // Capture exclusion is the shipping behaviour; the spike opt-out is
        // what lets a screenshot of the GPUI window be taken for UI debugging.
        let capture = if std::env::var("NEX_GPUI_SPIKE_CAPTURE").is_ok() {
            crate::logging::info("[gpui] capture exclusion disabled for this run");
            -1
        } else {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
        };
        crate::logging::info(&format!(
            "[gpui] styles previous_ex=0x{previous:x} interactive={interactive} topmost={topmost} capture_exclusion={capture}"
        ));
    }
}

/// `NEX_GPUI_SPIKE_INTERACTIVE=1` makes the spike window a normal, focusable
/// window so the search field can be typed into (including IME). Off by
/// default because it takes input away from the real panel.
fn interactive_mode() -> bool {
    std::env::var("NEX_GPUI_SPIKE_INTERACTIVE")
        .map(|value| value != "0")
        .unwrap_or(false)
        || only_mode()
}

/// `NEX_GPUI_SPIKE_ONLY=1`: hide the WebView child so GPUI is what you see,
/// for comparing and testing against the real panel. The tao window, glass,
/// hotkey and tray keep running underneath.
pub(crate) fn only_mode() -> bool {
    std::env::var("NEX_GPUI_SPIKE_ONLY")
        .map(|value| value != "0")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::accept_host_query;
    use super::{ICON_LOAD_BATCH, ICON_MISS_RETRY, IconLoads, prune_icons, row_views};
    use crate::overlay::model::{OverlayRow, OverlayRowRole, QuickLaunchItem, ShimState};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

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
            clipboard_full_image: None,
            clipboard_thumbnail_png: None,
            tile_size: None,
            command_kind: String::new(),
            launch_count: 0,
            last_launched_at: 0,
        }
    }

    #[test]
    fn gpui_rows_take_thumbnail_bytes_not_data_uris() {
        let mut clip = row("", "clip-1", "");
        clip.role = OverlayRowRole::ClipboardHistory;
        clip.clipboard_thumbnail = Some("data:image/png;base64,AAAA".to_string());
        clip.clipboard_thumbnail_png = Some(Arc::from(&[1u8, 2, 3][..]));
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
        assert_eq!(thumb.key, "clip-1:3");

        // Equality goes by key: same key, same row, whatever the bytes.
        let mut other = views[1].clone();
        other.thumbnail.as_mut().unwrap().png = Arc::from(&[9u8][..]);
        assert!(views[1] == other);
        other.thumbnail.as_mut().unwrap().key = "clip-1:4".to_string();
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
        let mut icons = HashMap::new();
        for path in ["kept", "gone"] {
            icons.insert(
                path.to_string(),
                Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0])),
            );
        }
        let dropped = prune_icons(&mut icons, |path| path == "kept");
        assert_eq!(dropped.len(), 1);
        assert!(icons.contains_key("kept") && !icons.contains_key("gone"));
        assert!(prune_icons(&mut icons, |_| true).is_empty());
    }

    #[test]
    fn host_query_sync_rules() {
        // Nothing to do when they agree.
        assert!(!accept_host_query("abc", "abc"));
        // A reset always wins.
        assert!(accept_host_query("", "abc"));
        // The host lagging one keystroke behind must not rewind the field.
        assert!(!accept_host_query("ab", "abc"));
        // A host-side extension (completion) is accepted.
        assert!(accept_host_query("abcd", "abc"));
        // An unrelated host change replaces the field.
        assert!(accept_host_query("xyz", "abc"));
    }

    #[test]
    fn tab_rules_match_the_page() {
        use super::tab_matches_row;
        use crate::overlay::model::OverlayRowRole::*;
        use crate::overlay::gpui_host::Tab;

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
        assert!(!tab_matches_row(Tab::Files, QuickLaunch, "file"));
    }
}
