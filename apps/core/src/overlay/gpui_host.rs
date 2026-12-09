//! GPUI panel spike for the migration (#528).
//!
//! Opens a GPUI window with the overlay's Win32 styling on a secondary thread,
//! beside the existing WebView2 panel. Nothing is replaced yet: the feature is
//! off by default and only runs when `NEX_GPUI_SPIKE` is set, so the tao event
//! loop and the glass presenter keep working unchanged.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use gpui::{
    App, Application, Bounds, Context, Focusable, IntoElement, Render, StatefulInteractiveElement,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    div, prelude::*, px, size, uniform_list,
};
use raw_window_handle::HasWindowHandle;

use super::gpui_theme::{Theme, ThemeMode};
use super::gpui_widgets::{SearchInput, pill, result_row, tooltip};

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

struct PanelSpike {
    theme: Theme,
    search: gpui::Entity<SearchInput>,
    selected: usize,
}

impl Render for PanelSpike {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .size_full()
            .p(self.theme.pad_x)
            .rounded(self.theme.r_xl)
            .border_1()
            .bg(self.theme.bg_raised)
            .border_color(self.theme.border)
            .text_color(self.theme.text)
            .child(self.search.clone())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id("spike-pill")
                            .child(pill(&self.theme, "GPUI spike"))
                            .tooltip(tooltip(self.theme, "Hover tooltip")),
                    )
                    .child(pill(&self.theme, "Enter")),
            )
            .child(uniform_list("results", 200, cx.processor(|this, range, _window, _cx| {
                let mut rows = Vec::new();
                for ix in range {
                    rows.push(result_row(
                        this.theme,
                        ix == this.selected,
                        format!("Result {}", ix + 1),
                        Some("virtualized result row"),
                        Some("12"),
                    ));
                }
                rows
            })))
            .flex_1()
    }
}

/// Starts the GPUI panel window on its own thread. Called from the overlay host
/// once the tao window exists, so both event loops coexist in one process.
pub(crate) fn spawn(panel_hwnd: isize) {
    PANEL_HWND.store(panel_hwnd, Ordering::SeqCst);
    std::thread::spawn(|| {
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
                    let search =
                        cx.new(|cx| SearchInput::new(theme, "Search files, apps, actions...", cx));
                    let focus = search.read(cx).focus_handle(cx);
                    window.focus(&focus);
                    cx.new(move |_cx| PanelSpike { theme, search, selected: 0 })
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
            if interactive_mode() {
                // Manual input test: the panel hides as soon as the GPUI
                // window takes focus, so keep the field alive to type in it.
                crate::logging::info("[gpui] hide skipped (interactive)");
                return;
            }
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
                    std::thread::sleep(std::time::Duration::from_millis(320));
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
        let capture = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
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
