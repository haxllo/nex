#[cfg(all(windows, not(feature = "gpui-panel")))]
compile_error!("Windows builds on this branch require the native gpui-panel renderer");

pub mod action_executor;
pub mod audio_mixer;
pub mod action_registry;
mod app_target;
pub(crate) mod application_watcher;
pub(crate) mod bookmarks;
pub(crate) mod calculator;
#[cfg(target_os = "windows")]
pub(crate) mod chat;
#[cfg(target_os = "windows")]
pub(crate) mod chat_tools;
#[cfg(test)]
mod chat_eval;
pub mod clipboard_history;
#[cfg(target_os = "windows")]
pub(crate) mod codex_auth;
pub(crate) mod command_job;
pub mod config;
pub mod config_watch;
#[cfg(target_os = "windows")]
pub(crate) mod console_signal;
pub mod control_panel;
pub mod core_service;
pub mod discovery;
mod dock_snapshot;
#[cfg(target_os = "windows")]
pub(crate) mod file_watcher;
#[cfg(target_os = "windows")]
pub(crate) mod file_watcher_consumer;
pub mod hotkey;
pub mod hotkey_runtime;
pub mod index_store;
pub mod indexing_progress;
pub mod ipc;
pub(crate) mod ipc_transport;
pub mod logging;
#[cfg(target_os = "windows")]
pub(crate) mod media;
#[cfg(target_os = "windows")]
pub(crate) mod mft_channel;
#[cfg(target_os = "windows")]
pub(crate) mod mft_discovery;
pub(crate) mod mft_protocol;
pub mod model;
#[cfg(target_os = "windows")]
pub(crate) mod overlay;
pub mod overlay_state;
pub mod plugin_sdk;
#[cfg(target_os = "windows")]
pub(crate) mod power_actions;
pub mod query_dsl;
pub(crate) mod recent_files;
pub mod runtime;
pub(crate) mod runtime_actions;
pub(crate) mod runtime_commands;
pub(crate) mod runtime_diagnostics;
pub(crate) mod runtime_hotkey;
pub(crate) mod runtime_index;
#[cfg(target_os = "windows")]
pub(crate) mod runtime_loop;
#[cfg(target_os = "windows")]
pub(crate) mod runtime_overlay_rows;
pub(crate) mod runtime_process;
pub(crate) mod runtime_search_session;
pub mod search;
pub(crate) mod search_worker;
#[cfg(target_os = "windows")]
pub(crate) mod secure_storage;
pub mod settings;
#[cfg(windows)]
pub mod wallpaper;
pub mod settings_catalog;
pub(crate) mod settings_snapshot;
pub mod startup;
pub mod status;
pub(crate) mod tantivy_search;
pub mod uninstall_registry;
pub mod update_install;
pub mod updater_apply;
pub mod updater_engine;
mod win_version_resource;
pub mod updater;
pub mod whats_new;
pub mod window_list;

/// Max settings-save IPC body (bytes). Mirrors the overlay IPC cap so the
/// settings path enforces the same bound on non-Windows test builds.
#[cfg(not(target_os = "windows"))]
pub(crate) fn overlay_ipc_max_bytes() -> usize {
    64 * 1024
}

/// Max settings-save IPC body (bytes) on Windows: the overlay IPC cap.
#[cfg(target_os = "windows")]
pub(crate) fn overlay_ipc_max_bytes() -> usize {
    overlay::ipc::MAX_IPC_BYTES
}
