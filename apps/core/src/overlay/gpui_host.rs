//! GPUI panel spike for the migration (#528).
//!
//! Opens a GPUI window with the overlay's Win32 styling on a secondary thread,
//! beside the existing WebView2 panel. Nothing is replaced yet: the feature is
//! off by default and only runs when `NEX_GPUI_SPIKE` is set, so the tao event
//! loop and the glass presenter keep working unchanged.

use std::collections::HashMap;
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
use super::gpui_widgets::{SearchInput, pill, result_row_with_icon};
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
    rows: Vec<RowView>,
    query: String,
    synced_once: bool,
    events: Sender<OverlayEvent>,
    scroll: UniformListScrollHandle,
    active_tab: Tab,
    compact: bool,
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
                    let (rows, query, placeholder_hint, compact_view) = {
                        let state = this.state.lock().unwrap_or_else(|error| error.into_inner());
                        let rows = if state.rows.is_empty() && state.quick_launch_visible {
                            state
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
                                })
                                .collect::<Vec<_>>()
                        } else {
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
                                })
                                .collect::<Vec<_>>()
                        };
                        (rows, state.query.clone(), state.placeholder_hint.clone(), state.compact_view)
                    };
                    // Resolve icons from the in-memory LRU only: the disk load
                    // belongs on a background task, not the GPUI foreground.
                    // shortcut: memory-only, preload misses off-thread later.
                    for row in &rows {
                        if row.icon_path.is_empty() || this.icons.contains_key(&row.icon_path) {
                            continue;
                        }
                        if let Some(bytes) = this.icon_cache.png_bytes_cached(&row.icon_path) {
                            let image =
                                gpui::Image::from_bytes(ImageFormat::Png, bytes.as_ref().clone());
                            this.icons.insert(row.icon_path.clone(), Arc::new(image));
                        }
                    }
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
                    if rows != this.rows || query != this.query || compact_view != this.compact {
                        let count_changed = rows.len() != this.rows.len();
                        let query_changed = query != this.query;
                        this.rows = rows;
                        this.query = query;
                        this.compact = compact_view;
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
            icon_cache,
            icons: HashMap::new(),
            rows: Vec::new(),
            query: String::new(),
            synced_once: false,
            events,
            scroll: UniformListScrollHandle::new(),
            active_tab: Tab::All,
            compact: false,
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

    fn handle_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "up" => self.move_selection(-1, cx),
            "down" => self.move_selection(1, cx),
            "enter" => {
                let _ = self.events.send(OverlayEvent::Submit);
            }
            "escape" => {
                self.search.update(cx, |input, cx| input.clear(cx));
                let _ = self.events.send(OverlayEvent::Escape);
            }
            _ => {}
        }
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
                let icon = self.icons.get(&row.icon_path).map(|image| {
                    img(ImageSource::Image(image.clone()))
                        .size(px(16.0))
                        .into_any_element()
                });
                let element = result_row_with_icon(
                    self.theme,
                    row.selected,
                    row.title.clone(),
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
        // Compact view: one bar - field plus Quick Launch pills, like the
        // page's short window (power control hidden there).
        if self.compact {
            return div()
                .flex()
                .items_center()
                .gap_2()
                .size_full()
                .p(px(8.0))
                .rounded(theme.r_xl)
                .bg(theme.bg_raised)
                .border_1()
                .border_color(theme.border)
                .text_color(theme.text)
                .on_key_down(cx.listener(Self::handle_key))
                .child(div().flex_1().child(self.search.clone()))
                .children(
                    self.rows
                        .iter()
                        .take(4)
                        .map(|row| pill(&theme, row.title.clone())),
                )
                .into_any_element();
        }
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
            .on_key_down(cx.listener(Self::handle_key))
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
            .into_any_element()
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
