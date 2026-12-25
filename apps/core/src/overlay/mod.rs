//! Native Windows overlay for Nex.
//!
//! GPUI owns the launcher renderer; the shared Windows host coordinates
//! native input, shell integration, and runtime commands.
//!
//! Architecture:
//!   * [`host`]    — shared Tao event loop and native window coordination.
//!   * [`model`]   — `OverlayEvent`, `OverlayRow`, `OverlayRowRole`,
//!                    `ShimState`, `Theme`.
//!   * [`icons`]   — LRU PNG-byte cache for app icons.
//!   * [`icon_disk_cache`] — bounded, fingerprint-validated PNG store
//!                    behind the icon LRU (survives restarts).
//!   * [`shim`]    — `NativeOverlayShell` imperative API the runtime
//!                    speaks; forwards setters to the host via
//!                    `UiCommand` events.
//!   * [`platform`] — system-theme detect, instance signaling
//!                    (`FindWindowW` + registered window messages).
//!   * [`hotkey`]  — `RegisterHotKey` + `GetMessageW` listener thread.
//!   * [`tray`]    — system tray icon with context menu.
//!   * [`refraction`] — native glass composition.

#[cfg(target_os = "windows")]
mod launcher_metrics;
#[cfg(target_os = "windows")]
pub(crate) mod host;
#[cfg(all(target_os = "windows", feature = "gpui-panel"))]
mod gpui_acrylic;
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
pub(crate) mod dock_shape;

#[cfg(target_os = "windows")]
pub use model::{OverlayEvent, OverlayRow, OverlayRowRole};

#[cfg(target_os = "windows")]
pub use shim::NativeOverlayShell;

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
