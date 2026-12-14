//! A GPUI build need not have a GPUI launcher. Share the launcher's
//! application when selected, or start the desktop loop on first demand.
//! Never start a second GPUI application after a shared runtime fails.
use super::{Prepare, bridge::Bridge, render};
use crate::overlay::{gpui_chrome::LauncherAssets, gpui_host, gpui_theme::register_launcher_fonts};
use async_channel::{Receiver, Sender};
use gpui::{
    App, Application, Bounds, Context, Render, Window, WindowBounds, WindowKind, WindowOptions,
    div, prelude::*, px, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

static BRIDGE: Bridge<Prepare> = Bridge::new();

/// Called on the existing launcher or comparison thread. Neither AppBar
/// failure nor disabling the bar must ever stop this application.
pub(in crate::overlay) fn install(cx: &mut App) {
    if let Some(rx) = BRIDGE.shared_receiver() {
        serve(cx, rx, false);
    }
}

fn serve(cx: &mut App, rx: Receiver<Prepare>, dedicated: bool) {
    cx.spawn(async move |cx| {
        while let Ok(p) = rx.recv().await {
            let _ = cx.update(|cx| render::start(p, cx));
        }
        if dedicated {
            let _ = cx.update(|cx| cx.quit());
        }
    })
    .detach();
    BRIDGE.ready();
    crate::logging::info(if dedicated {
        "[nex][desktop] GPUI bridge ready; dedicated desktop loop"
    } else {
        "[nex][bar] page-free GPUI bridge ready; shared launcher loop"
    });
}

// GPUI 0.2 on Windows posts WM_QUIT when the last platform window closes.
// Keep a hidden lifetime window with no focus request rather
// than a hidden launcher, a second strip or a new renderer each fullscreen
// transition. It gets no shell lease, content, input routes or show command.
struct LoopAnchor;
impl Render for LoopAnchor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

// On Windows, GPUI defers the requested placement when show=false, and
// handle_display_change_msg calls ShowWindow(SW_SHOWNORMAL) even for
// hidden windows if their monitor disappears. Only the lifetime anchor
// must ignore that restoration. The real strip still receives all events.
mod anchor {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };

    unsafe extern "system" fn hidden(
        hwnd: HWND,
        msg: u32,
        w: WPARAM,
        l: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        match msg {
            WM_DISPLAYCHANGE | WM_NCCALCSIZE => 0,
            _ => unsafe { DefSubclassProc(hwnd, msg, w, l) },
        }
    }

    pub(super) fn pin(hwnd: HWND) -> bool {
        unsafe {
            if SetWindowSubclass(hwnd, Some(hidden), 0x4e4241, 0) == 0 {
                return false;
            }
            SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP as isize);
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let required = (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | required);
            // Apply the tiny backing size now, not on first activation
            // (which will never come). Never request focus or visibility.
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & required == required
                && SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    1,
                    1,
                    SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_HIDEWINDOW,
                ) != 0
                && IsWindowVisible(hwnd) == 0
        }
    }

    #[test]
    fn gpui_display_disconnect_cannot_reach_the_anchors_restore_handler() {
        // Stand in for GPUI's ShowWindow path with a marker, never an actual
        // show or physical display change. No registration or shell lease.
        unsafe extern "system" fn restore(
            hwnd: HWND,
            msg: u32,
            w: WPARAM,
            l: LPARAM,
            _: usize,
            _: usize,
        ) -> LRESULT {
            if msg == WM_DISPLAYCHANGE {
                return 42;
            }
            unsafe { DefSubclassProc(hwnd, msg, w, l) }
        }
        unsafe {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                600,
                400,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            assert_ne!(SetWindowSubclass(hwnd, Some(restore), 0x4e4242, 0), 0);
            assert_eq!(SendMessageW(hwnd, WM_DISPLAYCHANGE, 0, 0), 42);
            assert!(pin(hwnd));
            assert_eq!(SendMessageW(hwnd, WM_DISPLAYCHANGE, 0, 0), 0);
            assert_eq!(IsWindowVisible(hwnd), 0);
            let mut bounds = windows_sys::Win32::Foundation::RECT::default();
            assert_ne!(GetClientRect(hwnd, &mut bounds), 0);
            assert_eq!((bounds.right, bounds.bottom), (1, 1));
            DestroyWindow(hwnd);
        }
    }
}

fn start_dedicated() -> Sender<Prepare> {
    let (tx, rx) = async_channel::bounded(1);
    let result = std::thread::Builder::new()
        .name("nex-desktop-gpui".into())
        .spawn(move || {
            // GPUI 0.2 requires DXGI 1.6 and shows a modal error if the
            // factory is unavailable. Older Windows builds should just keep
            // their existing desktop and launcher instead of losing the edge.
            use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, IDXGIFactory6};
            if unsafe { CreateDXGIFactory2::<IDXGIFactory6>(Default::default()) }.is_err() {
                crate::logging::warn("[nex][desktop] DXGI 1.6 unavailable; desktop GPUI owner disabled");
                return;
            }
            Application::new()
                .with_assets(LauncherAssets)
                .run(move |cx| {
                    if rx.is_closed() {
                        cx.quit();
                        return;
                    }
                    register_launcher_fonts(cx);
                    let bounds = Bounds::centered(None, size(px(1.), px(1.)), cx);
                    let anchor = cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            kind: WindowKind::PopUp,
                            show: false,
                            focus: false,
                            is_resizable: false,
                            titlebar: None,
                            ..Default::default()
                        },
                        |_, cx| cx.new(|_| LoopAnchor),
                    );
                    let pinned = anchor.is_ok_and(|handle| {
                        handle
                            .update(cx, |_, window, _| {
                                window
                                    .window_handle()
                                    .is_ok_and(|handle| match handle.as_raw() {
                                        RawWindowHandle::Win32(h) => anchor::pin(h.hwnd.get() as _),
                                        _ => false,
                                    })
                            })
                            .unwrap_or(false)
                    });
                    if !pinned {
                        crate::logging::warn("[nex][bar] GPUI lifetime window unavailable");
                        cx.quit();
                        return;
                    }
                    gpui_host::native_dock::install_on_desktop_loop(cx);
                    serve(cx, rx, true);
                });
        });
    if result.is_err() {
        crate::logging::warn("[nex][bar] GPUI thread unavailable");
    }
    tx
}

/// Settings can request a native Dock without opting into the Launcher.
/// An enabled AppBar may have already started this same application.
pub(in crate::overlay) fn ensure_desktop_loop() {
    if !gpui_host::launcher_loop_requested() {
        let _ = BRIDGE.get(false, start_dedicated);
    }
}

pub(super) fn bridge() -> Result<&'static Sender<Prepare>, &'static str> {
    if gpui_host::requested_only() && gpui_host::owner_hwnd().is_none() {
        return Err("shared launcher unavailable");
    }
    BRIDGE
        .get(gpui_host::launcher_loop_requested(), start_dedicated)
        .ok_or("GPUI bridge unavailable")
}

pub(super) fn shutdown() {
    BRIDGE.shutdown();
}
