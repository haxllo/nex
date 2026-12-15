//! WebView2 overlay for Nex.
//!
//! A borderless, transparent, always-on-top tao window hosts a wry
//! WebView that renders the premium cmdk-style UI from embedded
//! HTML/CSS/JS assets. The Rust side pushes state to JS via
//! `evaluate_script("window.nex.apply(..)")` and receives input via
//! the wry IPC handler, translating it into the existing
//! [`OverlayEvent`] channel the runtime worker drains.
//!
//! Architecture:
//!   * [`host`]    — tao event loop + wry WebView + warm-then-release.
//!   * [`model`]   — `OverlayEvent`, `OverlayRow`, `OverlayRowRole`,
//!                    `ShimState`, `Theme`.
//!   * [`icons`]   — LRU PNG-byte cache for the `nexasset://icon/…`
//!                    custom protocol.
//!   * [`icon_disk_cache`] — bounded, fingerprint-validated PNG store
//!                    behind the icon LRU (survives restarts).
//!   * [`shim`]    — `NativeOverlayShell` imperative API the runtime
//!                    speaks; forwards setters to the host via
//!                    `UiCommand` events.
//!   * [`platform`] — system-theme detect, instance signaling
//!                    (`FindWindowW` + registered window messages).
//!   * [`hotkey`]  — `RegisterHotKey` + `GetMessageW` listener thread.
//!   * [`tray`]    — system tray icon with context menu.
//!   * [`refraction`] — native glass spike: D3D11 child beneath WebView.

#[cfg(target_os = "windows")]
mod launcher_metrics;
#[cfg(target_os = "windows")]
pub(crate) mod host;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
mod gpui_artwork;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
mod gpui_chrome;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
mod gpui_grid;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
mod gpui_scrollbar;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
pub(crate) mod gpui_host;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
pub(crate) mod gpui_theme;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
pub(crate) mod gpui_widgets;
#[cfg(target_os = "windows")]
pub(crate) mod indexing_progress;
#[cfg(target_os = "windows")]
pub(crate) mod file_picker;
#[cfg(target_os = "windows")]
pub(crate) mod ipc;
#[cfg(target_os = "windows")]
pub(crate) mod hotkey;
#[cfg(target_os = "windows")]
mod icon_raster;
#[cfg(target_os = "windows")]
pub(crate) mod icons;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod icon_disk_cache;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
mod state_bridge;
#[cfg(target_os = "windows")]
pub(crate) mod model;
#[cfg(target_os = "windows")]
pub(crate) mod result_context;
#[cfg(target_os = "windows")]
pub(crate) mod platform;

#[cfg(target_os = "windows")]
pub(crate) mod power_menu;

pub(crate) mod probe;
#[cfg(target_os = "windows")]
pub(crate) mod shim;
#[cfg(target_os = "windows")]
pub(crate) mod tray;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod shell_surface;
#[cfg(target_os = "windows")]
pub(crate) mod bar;
#[cfg(target_os = "windows")]
pub(crate) mod taskbar;
pub(crate) mod refraction;
pub(crate) mod glass_ps;

#[cfg(target_os = "windows")]
pub use model::{OverlayEvent, OverlayRow, OverlayRowRole};

#[cfg(target_os = "windows")]
pub use shim::NativeOverlayShell;

/// Serialises every WebView2 environment creation in the process.
///
/// wry builds a separate environment per WebView on Windows, over one user-data
/// folder. Two of them created concurrently from different threads fail the second
/// controller with `ERROR_INVALID_STATE` (0x8007139F) - that is what took the app
/// down when the settings window was opened. The lock keeps every creation
/// sequential without forcing them all onto the host thread, which is what the bar
/// needed: building its page there blocked the UI for 7.7 s.
///
/// Held across the whole `build()`, not just the environment call: the controller
/// and the page load are part of the same creation.
#[cfg(all(windows, not(feature = "gpui-panel")))]
pub(crate) fn lock_webview_build() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(target_os = "windows")]
pub use platform::{
    is_instance_window_present, signal_existing_instance_quit, signal_existing_instance_show,
};

#[cfg(not(target_os = "windows"))]
pub fn is_instance_window_present() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn signal_existing_instance_show(_target_pids: &[u32]) -> Result<bool, String> {
    Ok(false)
}

#[cfg(not(target_os = "windows"))]
pub fn signal_existing_instance_quit(_target_pids: &[u32]) -> Result<bool, String> {
    Ok(false)
}
