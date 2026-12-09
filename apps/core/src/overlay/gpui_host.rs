//! GPUI panel spike for the migration (#528).
//!
//! Opens a GPUI window with the overlay's Win32 styling on a secondary thread,
//! beside the existing WebView2 panel. Nothing is replaced yet: the feature is
//! off by default and only runs when `NEX_GPUI_SPIKE` is set, so the tao event
//! loop and the glass presenter keep working unchanged.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use gpui::{
    App, Application, Bounds, Context, IntoElement, Render, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use raw_window_handle::HasWindowHandle;

use super::gpui_theme::{Theme, ThemeMode};

#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::RECT;
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, HWND_TOPMOST, GetWindowRect, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOWNA, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

/// The GPUI window's HWND, published once the window exists.
static SPIKE_HWND: AtomicIsize = AtomicIsize::new(0);
/// The WebView2 panel HWND, used to mirror its position and size.
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

struct PanelSpike {
    theme: Theme,
}

impl Render for PanelSpike {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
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
            .child("GPUI panel spike")
            .child("warm window, styled like the overlay")
    }
}

/// Starts the GPUI panel window on its own thread. Called from the overlay host
/// once the tao window exists, so both event loops coexist in one process.
pub(crate) fn spawn(panel_hwnd: isize) {
    PANEL_HWND.store(panel_hwnd, Ordering::SeqCst);
    std::thread::spawn(|| {
        let started = Instant::now();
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
                |_window, cx| {
                    cx.new(|_cx| PanelSpike {
                        theme: Theme::for_mode(ThemeMode::Dark),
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

#[cfg(target_os = "windows")]
fn apply_panel_styles(hwnd: windows_sys::Win32::Foundation::HWND) {
    unsafe {
        let previous = SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            WS_EX_TOOLWINDOW as isize
                | WS_EX_TOPMOST as isize
                // Placeholder only: click-through and never activating, so the
                // WebView panel underneath keeps owning mouse and focus until
                // GPUI actually replaces it.
                | WS_EX_TRANSPARENT as isize
                | WS_EX_NOACTIVATE as isize,
        );
        let topmost = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let capture = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        crate::logging::info(&format!(
            "[gpui] styles previous_ex=0x{previous:x} topmost={topmost} capture_exclusion={capture}"
        ));
    }
}
