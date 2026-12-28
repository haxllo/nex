//! The app library is a launcher session, not a synthetic search query.
//! Only the display page crosses the presenter boundary. The authoritative
//! launch identities and the inventory stay on this side of the bridge.
mod catalog;

use super::{OverlayEvent, RuntimeWorker, SearchItem, dock_inventory::Inventory};
use crate::core_service::LaunchTarget;
use crate::overlay::model::{AppPage, LauncherEntry, OverlayRowRole};
use crate::runtime_overlay_rows::{header_row, result_row};
use catalog::Catalog;

#[derive(Default)]
pub(super) struct Library {
    worker: Option<Inventory<(u64, Catalog)>>,
    catalog: Option<Catalog>,
    displayed: Vec<SearchItem>,
}

impl RuntimeWorker {
    pub(super) fn open_app_library(&mut self, entry: LauncherEntry) {
        if self.settings_open
            || self.overlay.is_visible()
            || self.overlay.is_chat_file_picker_active()
        {
            return;
        }
        self.current_rows.clear();
        self.current_results.clear();
        self.last_query.clear();
        self.pending_show_all = None;
        self.pending_confirmation = None;
        self.apps_expanded = None;
        self.search_session.clear();
        self.search_worker.clear_session();
        self.library.displayed.clear();
        self.library.catalog = None;
        self.overlay.begin_app_library(entry);
        self.overlay_state.set_visible(true);
        self.request_app_library();
    }

    pub(super) fn request_app_library(&mut self) {
        if self.library.worker.is_none() {
            let service = self.service.clone();
            let events = self.event_tx.clone();
            let worker = Inventory::spawn(
                move || {
                    let (generation, apps) = service
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .cached_app_snapshot();
                    (generation, Catalog::new(apps))
                },
                move || events.send(OverlayEvent::AppLibraryReady).is_ok(),
            );
            let Ok(worker) = worker else {
                self.overlay
                    .set_status_text_and_refresh("Could not load apps. Reopen All apps to retry.");
                return;
            };
            self.library.worker = Some(worker);
        }
        if let Some(worker) = &mut self.library.worker {
            // If a previous request is still running, consume it only when it
            // represents the current index. No unread jobs accumulate.
            worker.request();
        }
    }

    pub(super) fn app_library_ready(&mut self) {
        let Some((generation, apps)) = self.library.worker.as_mut().and_then(Inventory::take)
        else {
            return;
        };
        let Some(page) = self.overlay.app_library() else {
            return;
        };
        if self
            .service
            .try_read()
            .is_ok_and(|s| s.search_generation() != generation)
        {
            self.request_app_library();
            return;
        }
        self.library.catalog = Some(apps);
        self.render_app_page(page.index);
    }

    pub(super) fn render_app_page(&mut self, index: usize) {
        let Some(catalog) = self.library.catalog.as_ref() else {
            return;
        };
        let (query, source) = self.overlay.query_snapshot();
        let page = catalog.page(&self.runtime_config.quick_launch.pinned, &query, index);
        let mut section = "";
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        for (label, item) in page.entries {
            if label != section {
                rows.push(header_row(label));
                section = label;
            }
            rows.push(result_row(item, targets.len(), OverlayRowRole::Item, false));
            targets.push(item.clone());
        }
        let message = if page.total > 0 {
            ""
        } else if query.trim().is_empty() {
            "No indexed apps yet"
        } else {
            "No matching apps"
        };
        let meta = AppPage {
            index: page.index,
            pages: page.pages,
            total: page.total,
        };
        if self.overlay.set_app_page(&rows, source, meta, message) {
            self.library.displayed = targets;
        }
    }

    // A bare WebView position is never an activation. Both presenters resolve
    // a revision-bound row first, then we recheck the full installed identity.
    pub(super) fn launch_library_app(&mut self, index: usize) {
        let Some(app) = self.library.displayed.get(index).cloned() else {
            return;
        };
        let installed = self.service.try_read().ok().map(|service| {
            service.with_cached_items(|items| catalog::still_installed(items, &app))
        });
        match installed {
            Some(true) => {}
            Some(false) => {
                self.overlay
                    .set_status_text_and_refresh("App no longer available");
                self.request_app_library();
                return;
            }
            None => {
                self.overlay
                    .set_status_text_and_refresh("The app index is busy. Try again.");
                return;
            }
        }
        self.overlay.hide_sync();
        self.overlay_state.on_escape();
        // Launch the exact verified target. A second ID lookup must never
        // redirect the request to a new installation during the handoff.
        let result = {
            let service = self.service_read_for_action("launch");
            let result = service.launch(LaunchTarget::Path(&app.path));
            if result.is_ok() {
                let _ = service.record_successful_launch_by_id(&app.id);
            }
            result
        };
        if let Err(error) = result {
            self.report_action_failure(&format!("Launch error: {error}"));
        }
    }
}
