use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, Config};
use crate::core_service::CoreService;
use crate::plugin_sdk::PluginRegistry;
use crate::runtime::log_info;
use crate::runtime::log_warn;
use crate::runtime_overlay_rows::PendingConfirmation;
use crate::runtime_search_session::OverlaySearchSession;
#[cfg(target_os = "windows")]
use crate::overlay::NativeOverlayShell;

#[cfg(target_os = "windows")]
const QUEUED_DISCOVERY_REINDEX_DEBOUNCE_MS: u64 = 1200;
#[cfg(target_os = "windows")]
/// How long the indexer may park a `sync` while idle. A missed wake-up is
/// recovered when it elapses.
#[cfg(target_os = "windows")]
const SYNC_LONG_POLL: Duration = Duration::from_secs(25);
/// Shorter wait during a full pass so the progress window keeps moving.
#[cfg(target_os = "windows")]
const SYNC_LONG_POLL_FULL_PASS: Duration = Duration::from_millis(750);
/// Poll cadence when the indexer answers early (old indexer without
/// `wait_ms`, unreachable, or a delta that could not be applied).
#[cfg(target_os = "windows")]
const SYNC_FALLBACK_POLL: Duration = Duration::from_secs(2);
/// Coalesces back-to-back deltas after one was applied.
#[cfg(target_os = "windows")]
const SYNC_APPLY_PAUSE: Duration = Duration::from_millis(100);

/// Safety net only: config edits arrive via `config_watch`; the mtime check
/// covers a missed directory event.
const CONFIG_RELOAD_POLL_INTERVAL: Duration = Duration::from_secs(30);

#[cfg(target_os = "windows")]
#[derive(Debug)]
pub(crate) struct RuntimeConfigWatcher {
    pub(crate) path: std::path::PathBuf,
    pub(crate) last_checked: Instant,
    pub(crate) last_modified: Option<SystemTime>,
    /// Set by the directory watcher; forces a check ahead of the slow poll.
    pub(crate) dirty: Arc<AtomicBool>,
}

#[cfg(target_os = "windows")]
#[derive(Debug)]
pub(crate) struct BackgroundIndexRefresh {
    pub(crate) completed: Arc<AtomicBool>,
    pub(crate) result: Arc<Mutex<Option<Result<crate::core_service::IndexRefreshReport, String>>>>,
    pub(crate) cache_applied: bool,
    pub(crate) indexes_synced: bool,
    pub(crate) initial_cache_empty: bool,
    pub(crate) pending_discovery_reindex: bool,
    pub(crate) pending_discovery_reindex_due_at: Option<Instant>,
    pub(crate) pending_discovery_reindex_requests: usize,
    pub(crate) started_at: Instant,
    pub(crate) startup_started_at: Instant,
    pub(crate) apply_started: Arc<AtomicBool>,
    pub(crate) apply_done: Arc<AtomicBool>,
    /// Set in `NexUIProcess`: the indexer publishes snapshots and a monitor
    /// thread reports when one has been applied.
    pub(crate) ui_snapshot_applied: Option<Arc<AtomicBool>>,
}

#[cfg(target_os = "windows")]
pub(crate) fn start_background_index_refresh(
    service: &Arc<RwLock<CoreService>>,
    _config: &Config,
    initial_cache_empty: bool,
    startup_started_at: Instant,
) -> BackgroundIndexRefresh {
    // The UI process never indexes: discovery and Tantivy live in the indexer.
    start_ui_snapshot_sync(service, initial_cache_empty, startup_started_at)
}

/// `NexUIProcess` never discovers or indexes locally: it mirrors the indexer's
/// published snapshot into its in-memory search set.
#[cfg(target_os = "windows")]
fn start_ui_snapshot_sync(
    service: &Arc<RwLock<CoreService>>,
    initial_cache_empty: bool,
    startup_started_at: Instant,
) -> BackgroundIndexRefresh {
    let applied = Arc::new(AtomicBool::new(false));
    let applied_worker = applied.clone();
    let service = Arc::clone(service);
    std::thread::spawn(move || {
        let mut uninstall_apps = crate::uninstall_registry::context::SnapshotApps::default();
        let mut last_generation = 0_u64;
        let mut last_instance = 0_u64;
        loop {
            let full_pass_active = crate::indexing_progress::latest_indexer_progress()
                .full_pass
                .is_some();
            let wait = if full_pass_active {
                SYNC_LONG_POLL_FULL_PASS
            } else {
                SYNC_LONG_POLL
            };
            let poll_started = Instant::now();
            let applied_generation = match sync_indexer_snapshot(last_generation, last_instance, wait)
            {
                SnapshotSync::Unchanged => None,
                SnapshotSync::Unreachable => {
                    crate::ipc::ensure_indexer_running(crate::ipc::INDEXER_ENDPOINT);
                    None
                }
                SnapshotSync::Full(generation, instance, items) => {
                    let count = items.len();
                    let app_updates = uninstall_apps.updates(&items);
                    let mut applied = false;
                    // The main loop only takes short read locks; retry a
                    // write instead of stalling it behind a writer request.
                    for _ in 0..40 {
                        match service.try_write() {
                            Ok(svc) => {
                                svc.apply_external_snapshot(items);
                                applied_worker.store(true, Ordering::Release);
                                log_info(&format!(
                                    "[nex] ui_snapshot_applied items={count} generation={generation} instance={instance}"
                                ));
                                applied = true;
                                break;
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(50)),
                        }
                    }
                    if applied { uninstall_apps.apply(true, app_updates, &[]); }
                    applied.then_some((generation, instance))
                }
                SnapshotSync::Delta(generation, instance, upserts, deleted) => {
                    let app_updates = uninstall_apps.updates(&upserts);
                    let removed_apps: Vec<_> = deleted.iter().filter(|id| uninstall_apps.tracks(id)).cloned().collect();
                    let upserts_n = upserts.len();
                    let deleted_n = deleted.len();
                    let mut outcome = None;
                    for _ in 0..40 {
                        match service.try_write() {
                            Ok(svc) => {
                                let changed = svc.apply_external_delta(upserts, deleted);
                                applied_worker.store(true, Ordering::Release);
                                log_delta_applied(upserts_n, deleted_n, changed, generation, instance);
                                outcome = Some((generation, instance));
                                break;
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(50)),
                        }
                    }
                    if outcome.is_some() { uninstall_apps.apply(false, app_updates, &removed_apps); }
                    outcome
                }
            };

            // Resolve action capabilities only after giving the new search rows to the UI.
            uninstall_apps.publish_if_due();
            if let Some((generation, instance)) = applied_generation {
                last_generation = generation;
                last_instance = instance;
            }
            // A long-poll that returned well before its wait means the
            // indexer did not park (old build, unreachable, failed apply):
            // fall back to interval polling instead of spinning.
            let pause = if applied_generation.is_some() {
                SYNC_APPLY_PAUSE
            } else if poll_started.elapsed() < wait / 2 {
                if full_pass_active {
                    SYNC_LONG_POLL_FULL_PASS
                } else {
                    SYNC_FALLBACK_POLL
                }
            } else {
                Duration::ZERO
            };
            if !pause.is_zero() {
                std::thread::sleep(pause);
            }
        }
    });

    BackgroundIndexRefresh {
        completed: Arc::new(AtomicBool::new(true)),
        result: Arc::new(Mutex::new(None)),
        cache_applied: false,
        indexes_synced: false,
        initial_cache_empty,
        pending_discovery_reindex: false,
        pending_discovery_reindex_due_at: None,
        pending_discovery_reindex_requests: 0,
        started_at: Instant::now(),
        startup_started_at,
        apply_started: Arc::new(AtomicBool::new(true)),
        apply_done: Arc::new(AtomicBool::new(true)),
        ui_snapshot_applied: Some(applied),
    }
}

#[cfg(target_os = "windows")]
enum SnapshotSync {
    /// Nothing changed (or a rebuild is in flight); keep the last generation.
    Unchanged,
    Full(u64, u64, Vec<crate::model::SearchItem>),
    Delta(u64, u64, Vec<crate::model::SearchItem>, Vec<String>),
    Unreachable,
}

/// Log an applied delta, but keep no-op deltas from flooding the log.
///
/// Watch churn over an excluded path used to produce one of these several
/// times a second with `upserts=0`, which buried real diagnostics. Real changes
/// are logged every time because they are rare and worth seeing; no-ops are
/// folded into one suppressed-total line per minute so the fact that the UI is
/// dropping them is still observable.
fn log_delta_applied(
    upserts: usize,
    deletes: usize,
    changed: bool,
    generation: u64,
    instance: u64,
) {
    use std::sync::atomic::AtomicU64;
    use std::sync::OnceLock;

    static NOOP_COUNT: AtomicU64 = AtomicU64::new(0);
    static LAST_NOOP_LOG: OnceLock<Mutex<Instant>> = OnceLock::new();
    const NOOP_LOG_INTERVAL: Duration = Duration::from_secs(60);

    if changed {
        let suppressed = NOOP_COUNT.swap(0, Ordering::Relaxed);
        if suppressed > 0 {
            log_info(&format!(
                "[nex] ui_delta_applied: {suppressed} no-op delta(s) suppressed since the last change"
            ));
        }
        log_info(&format!(
            "[nex] ui_delta_applied upserts={upserts} deletes={deletes} changed=true generation={generation} instance={instance}"
        ));
        return;
    }

    NOOP_COUNT.fetch_add(1, Ordering::Relaxed);
    let last = LAST_NOOP_LOG.get_or_init(|| Mutex::new(Instant::now()));
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    if last.elapsed() < NOOP_LOG_INTERVAL {
        return;
    }
    *last = Instant::now();
    let count = NOOP_COUNT.swap(0, Ordering::Relaxed);
    // Counted before the swap, so this batch is already included.
    log_info(&format!(
        "[nex] ui_delta_applied: {count} no-op delta(s) in the last {}s (nothing indexed changed)",
        NOOP_LOG_INTERVAL.as_secs()
    ));
}

/// One long-poll per call: the indexer reports whether the changelog moved and
/// ships items only when it did. The instance id distinguishes an indexer
/// restart from a sequence gap.
#[cfg(target_os = "windows")]
fn sync_indexer_snapshot(
    known_generation: u64,
    known_instance: u64,
    wait: Duration,
) -> SnapshotSync {
    use crate::ipc::{ipc_call_with_timeout, items_from_values, IpcRequest, INDEXER_ENDPOINT};
    use serde_json::{json, Value};

    let response = match ipc_call_with_timeout(
        INDEXER_ENDPOINT,
        &IpcRequest::new(
            "sync",
            json!({
                "generation": known_generation,
                "instance": known_instance,
                "wait_ms": wait.as_millis() as u64,
            }),
        ),
        wait + Duration::from_secs(15),
    ) {
        Ok(response) if response.ok => response,
        _ => {
            crate::indexing_progress::publish_indexer_progress(
                crate::indexing_progress::IndexerProgressReport {
                    reachable: false,
                    full_pass: None,
                },
            );
            return SnapshotSync::Unreachable;
        }
    };
    let Some(result) = response.result else {
        return SnapshotSync::Unchanged;
    };
    crate::indexing_progress::publish_indexer_progress(
        crate::indexing_progress::IndexerProgressReport {
            reachable: true,
            full_pass: result
                .get("full_pass")
                .and_then(crate::indexing_progress::FullPassSnapshot::from_json),
        },
    );
    if result
        .get("indexing")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !result
            .get("changed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return SnapshotSync::Unchanged;
    }
    let Some(generation) = result.get("generation").and_then(Value::as_u64) else {
        return SnapshotSync::Unchanged;
    };
    let instance = result
        .get("instance")
        .and_then(Value::as_u64)
        .unwrap_or(known_instance);
    if let Some(delta) = result.get("delta") {
        let upserts = delta
            .get("upserts")
            .and_then(Value::as_array)
            .map(|values| items_from_values(values))
            .unwrap_or_default();
        let deleted = delta
            .get("deleted")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        return SnapshotSync::Delta(generation, instance, upserts, deleted);
    }
    let Some(items) = result.get("items").and_then(Value::as_array) else {
        return SnapshotSync::Unchanged;
    };
    SnapshotSync::Full(generation, instance, items_from_values(items))
}

#[cfg(target_os = "windows")]
pub(crate) fn maybe_apply_background_index_refresh(
    service: &Arc<RwLock<CoreService>>,
    state: &mut BackgroundIndexRefresh,
    runtime_config: &Config,
) {
    if let Some(applied) = state.ui_snapshot_applied.clone() {
        if applied.load(Ordering::Acquire) && !state.cache_applied {
            state.cache_applied = true;
            state.indexes_synced = true;
            log_info(&format!(
                "[nex] startup_phase phase=indexing_completed elapsed_ms={} source=nex-indexer",
                state.startup_started_at.elapsed().as_millis()
            ));
        }
        return;
    }
    if state.cache_applied {
        if !state.indexes_synced {
            let svc = service.read().unwrap_or_else(|e| e.into_inner());
            match svc.sync_indexes_from_cache() {
                Ok(()) => {
                    state.indexes_synced = true;
                    log_info("[nex] Tantivy/FTS5 search indexes synced from cache");
                }
                Err(e) => {
                    log_warn(&format!(
                        "[nex] background indexing Tantivy/FTS5 sync failed: {e}"
                    ));
                }
            }
        }
        maybe_start_queued_discovery_reindex(service, state, runtime_config);
        return;
    }
    if !state.completed.load(Ordering::Acquire) {
        return;
    }

    let outcome = {
        let mut slot = match state.result.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        slot.take()
    };

    match outcome {
        Some(Ok(report)) => {
            let elapsed_ms = state.started_at.elapsed().as_millis();
            let startup_elapsed_ms = state.startup_started_at.elapsed().as_millis();
            log_info(&format!(
                "[nex] startup_phase phase=indexing_completed elapsed_ms={} worker_elapsed_ms={} indexed_items={} discovered={} upserted={} removed={}",
                startup_elapsed_ms,
                elapsed_ms,
                report.indexed_total,
                report.discovered_total,
                report.upserted_total,
                report.removed_total
            ));
            for provider in &report.providers {
                log_info(&format!(
                    "[nex] index_provider name={} discovered={} upserted={} removed={} skipped={} elapsed_ms={}",
                    provider.provider,
                    provider.discovered,
                    provider.upserted,
                    provider.removed,
                    provider.skipped,
                    provider.elapsed_ms
                ));
            }

            // Heavy cache/index apply runs off the UI thread.
            if !state.apply_started.swap(true, Ordering::AcqRel) {
                let service = Arc::clone(service);
                let apply_done = state.apply_done.clone();
                std::thread::spawn(move || {
                    let svc = service.read().unwrap_or_else(|e| e.into_inner());
                    match svc.reload_cache_from_store() {
                        Ok(cached_items) => {
                            let startup_elapsed_ms = 0usize;
                            let _ = startup_elapsed_ms;
                            log_info(&format!(
                                "[nex] startup_phase phase=cache_applied cached_items={}",
                                cached_items
                            ));
                            if let Err(e) = svc.sync_indexes_from_cache() {
                                log_warn(&format!(
                                    "[nex] background indexing Tantivy sync failed: {e}"
                                ));
                            } else {
                                log_info("[nex] Tantivy search index synced from cache");
                            }
                        }
                        Err(error) => {
                            log_warn(&format!(
                                "[nex] background indexing cache refresh failed: {error}"
                            ));
                        }
                    }
                    apply_done.store(true, Ordering::Release);
                });
            }
        }
        Some(Err(error)) => {
            log_warn(&format!("[nex] {error}"));
            state.apply_done.store(true, Ordering::Release);
        }
        None => {
            log_warn("[nex] background indexing completed without result");
            state.apply_done.store(true, Ordering::Release);
        }
    }

    if state.apply_done.load(Ordering::Acquire) {
        state.cache_applied = true;
        state.indexes_synced = true;

        if state.pending_discovery_reindex {
            log_info(
                "[nex] discovery settings queued during indexing; pending reindex remains scheduled",
            );
            maybe_start_queued_discovery_reindex(service, state, runtime_config);
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn queue_discovery_reindex_after_active_index(state: &mut BackgroundIndexRefresh) {
    if state.ui_snapshot_applied.is_some() {
        // The UI process does not discover; the indexer picks up root changes.
        return;
    }
    state.pending_discovery_reindex = true;
    state.pending_discovery_reindex_requests =
        state.pending_discovery_reindex_requests.saturating_add(1);
    state.pending_discovery_reindex_due_at =
        Some(Instant::now() + Duration::from_millis(QUEUED_DISCOVERY_REINDEX_DEBOUNCE_MS));
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn queued_discovery_reindex_is_due(
    cache_applied: bool,
    pending: bool,
    due_at: Option<Instant>,
    now: Instant,
) -> bool {
    cache_applied && pending && due_at.is_some_and(|due| now >= due)
}

#[cfg(target_os = "windows")]
pub(crate) fn maybe_start_queued_discovery_reindex(
    service: &Arc<RwLock<CoreService>>,
    state: &mut BackgroundIndexRefresh,
    runtime_config: &Config,
) {
    if !queued_discovery_reindex_is_due(
        state.cache_applied,
        state.pending_discovery_reindex,
        state.pending_discovery_reindex_due_at,
        Instant::now(),
    ) {
        return;
    }

    let request_count = state.pending_discovery_reindex_requests.max(1);
    let startup_started_at = state.startup_started_at;
    log_info(&format!(
        "[nex] discovery settings queued during indexing; starting debounced reindex requests={} debounce_ms={}",
        request_count,
        QUEUED_DISCOVERY_REINDEX_DEBOUNCE_MS
    ));
    log_info(&format!(
        "[nex] startup_phase phase=indexing_started elapsed_ms={} initial_cache_empty=false cached_items={}",
        startup_started_at.elapsed().as_millis(),
        service.read().unwrap_or_else(|e| e.into_inner()).cached_items_len()
    ));
    *state = start_background_index_refresh(service, runtime_config, false, startup_started_at);
}

#[cfg(target_os = "windows")]
pub(crate) fn config_file_modified_time(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

#[cfg(target_os = "windows")]
/// What a config poll actually decided.
///
/// The caller used to clone the whole `Config` and deep-compare it after every
/// call to find out whether anything had changed, on every event. The poll
/// already knows: it returns that here, so the caller can sync the search
/// worker's shared config only when the answer is "something" (CIQ-257).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ConfigReload {
    /// The file changed and was applied to the runtime's config.
    pub applied: bool,
    /// The applied config actually differs from the one it replaced. A save
    /// that only touched the file (mtime, comments) reports `applied` without
    /// this, so nothing derived from the config is invalidated for it.
    pub values_changed: bool,
    /// The hotkey changed, so the listener has to be retargeted or re-registered.
    pub hotkey_changed: bool,
}

pub(crate) fn maybe_apply_runtime_config_reload(
    overlay: &NativeOverlayShell,
    service: &CoreService,
    service_arc: &Arc<RwLock<CoreService>>,
    runtime_config: &mut Config,
    plugin_registry: &mut PluginRegistry,
    search_session: &mut OverlaySearchSession,
    pending_uninstall_confirmation: &mut Option<PendingConfirmation>,
    max_results: &mut usize,
    watcher: &mut RuntimeConfigWatcher,
    background_index_refresh: &mut BackgroundIndexRefresh,
) -> ConfigReload {
    if !watcher.dirty.swap(false, Ordering::AcqRel)
        && watcher.last_checked.elapsed() < CONFIG_RELOAD_POLL_INTERVAL
    {
        return ConfigReload::default();
    }
    watcher.last_checked = Instant::now();
    let modified = config_file_modified_time(watcher.path.as_path());
    if modified == watcher.last_modified {
        return ConfigReload::default();
    }
    watcher.last_modified = modified;

    match config::load(Some(watcher.path.as_path())) {
        Ok(next_config) => {
            let previous = runtime_config.clone();
            let hotkey_changed = next_config.hotkey != previous.hotkey;
            let index_db_path_changed = next_config.index_db_path != previous.index_db_path;
            let discovery_config_changed =
                config::discovery_settings_changed(&previous, &next_config);
            let mut discovery_reindex_queued = false;
            *runtime_config = next_config;
            *max_results = runtime_config.max_results as usize;
            let values_changed = *runtime_config != previous;

            overlay.set_performance_tuning(
                runtime_config.idle_cache_trim_ms,
                runtime_config.active_memory_target_mb,
                runtime_config.ui_warm_release_ms,
            );
            overlay.set_game_mode_enabled(runtime_config.game_mode_enabled);
            overlay.set_grid_view(runtime_config.grid_view);
            overlay.set_compact_view(!runtime_config.view_mode.shows_idle_feed());
            overlay.set_panel_background(runtime_config.panel_background);
            *plugin_registry = PluginRegistry::load_from_config(runtime_config);
            for warning in &plugin_registry.load_warnings {
                log_warn(&format!("[nex] plugin_warning {warning}"));
            }
            search_session.clear();
            *pending_uninstall_confirmation = None;

            if hotkey_changed {
                log_info(&format!(
                    "[nex] config hotkey changed ({} -> {}), re-registering listener",
                    previous.hotkey, runtime_config.hotkey
                ));
            }
            if index_db_path_changed {
                log_warn("[nex] config index_db_path changed; restart required to apply");
            }
            if !discovery_config_changed {
                if let Err(error) = service.apply_runtime_config(runtime_config) {
                    log_warn(&format!(
                        "[nex] runtime config apply failed after config reload: {error}"
                    ));
                }
            } else {
                if let Err(error) = service.reconfigure_runtime_providers(runtime_config) {
                    log_warn(&format!(
                        "[nex] provider reconfigure failed after config reload: {error}"
                    ));
                } else if background_index_refresh.ui_snapshot_applied.is_some() {
                    log_info(
                        "[nex] discovery settings changed; NexIndexerProcess reloads them",
                    );
                } else if background_index_refresh.cache_applied {
                    *background_index_refresh = start_background_index_refresh(
                        service_arc,
                        runtime_config,
                        false,
                        background_index_refresh.startup_started_at,
                    );
                    log_info("[nex] discovery settings changed; background reindex started");
                } else {
                    queue_discovery_reindex_after_active_index(background_index_refresh);
                    discovery_reindex_queued = true;
                    log_info(&format!(
                        "[nex] discovery settings changed while indexing is active; reindex queued debounce_ms={} requests={}",
                        QUEUED_DISCOVERY_REINDEX_DEBOUNCE_MS,
                        background_index_refresh.pending_discovery_reindex_requests
                    ));
                }
            }

            log_info(&format!(
                "[nex] config reloaded max_results={} mode={:?} show_files={} show_folders={} game_mode={} dsl={} clipboard={} uninstall_actions={} plugins_enabled={} plugins_actions={} index_seed_cap={}",
                runtime_config.max_results,
                runtime_config.search_mode_default,
                runtime_config.show_files,
                runtime_config.show_folders,
                runtime_config.game_mode_enabled,
                runtime_config.search_dsl_enabled,
                runtime_config.clipboard_enabled,
                runtime_config.uninstall_actions_enabled,
                runtime_config.plugins_enabled,
                plugin_registry.action_items.len(),
                runtime_config.index_max_items_per_query_seed,
            ));

            // Re-read mtime after config::load to absorb any self-writes
            // (migration, template generation) so the next poll doesn't
            // falsely detect a change.
            watcher.last_modified = config_file_modified_time(watcher.path.as_path());

            if discovery_config_changed {
                if discovery_reindex_queued {
                    overlay.set_status_text(
                        "Discovery settings queued; reindex starts after debounce",
                    );
                } else {
                    overlay.set_status_text("Discovery settings updated; reindexing...");
                }
            } else if index_db_path_changed {
                overlay.set_status_text("Restart required to apply index path changes");
            } else if hotkey_changed {
                overlay.set_status_text("Hotkey updated");
            } else {
                // Generic apply: don't leave a lingering "Settings applied"
                // status that resurfaces on the next show.
                overlay.set_status_text("");
            }
            return ConfigReload {
                applied: true,
                values_changed,
                hotkey_changed,
            };
        }
        Err(error) => {
            log_warn(&format!(
                "[nex] config reload skipped due to invalid config: {error}"
            ));
            return ConfigReload::default();
        }
        }
    }
