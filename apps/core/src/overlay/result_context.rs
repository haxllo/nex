//! Result menus describe an action on a painted row, never a caller-supplied
//! shell target. Both renderers offer the same actions and the runtime checks
//! the snapshot and the action again before resolving any path.

use super::model::{OverlayEvent, OverlayRowRole, ShimState, is_web_pin_target};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultAction {
    Open,
    RunAs,
    OpenFolder,
    CopyPath,
    Pin,
    Unpin,
    Uninstall,
    ManagePackage,
}

impl ResultAction {
    const ALL: [Self; 7] = [
        Self::Open,
        Self::RunAs,
        Self::OpenFolder,
        Self::CopyPath,
        Self::Pin,
        Self::Uninstall,
        Self::ManagePackage,
    ];

    #[cfg(feature = "gpui-panel")]
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::RunAs => "Run as administrator",
            Self::OpenFolder => "Open file location",
            Self::CopyPath => "Copy path",
            Self::Pin => "Pin to Quick Launch",
            Self::Unpin => "Unpin from Quick Launch",
            Self::Uninstall => "Uninstall",
            Self::ManagePackage => "Manage in Windows Settings",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultActionRequest {
    pub rows_revision: u64,
    pub index: usize,
    pub query: Arc<str>,
    pub action: ResultAction,
    pub uninstall_revision: Option<u32>,
}

pub(super) struct ResultContext<'a> {
    title: &'a str,
    path: &'a str,
    pin_path: Option<&'a str>,
    app: bool,
    filesystem: bool,
    uninstall_token: Option<(u32, Arc<str>)>,
}

impl ResultContext<'_> {
    fn allows(&self, action: ResultAction) -> bool {
        use ResultAction::*;
        match action {
            Open => true,
            RunAs => self.app && self.filesystem,
            OpenFolder | CopyPath => self.filesystem,
            Pin | Unpin => self.pin_path.is_some(),
            Uninstall => self
                .uninstall_token
                .as_ref()
                .is_some_and(|(_, t)| !t.starts_with("store:")),
            ManagePackage => self
                .uninstall_token
                .as_ref()
                .is_some_and(|(_, t)| t.starts_with("store:")),
        }
    }

    pub(super) fn uninstall_revision(&self) -> Option<u32> {
        self.uninstall_token.as_ref().map(|(revision, _)| *revision)
    }

    pub(super) fn actions(&self) -> impl Iterator<Item = ResultAction> + '_ {
        ResultAction::ALL
            .into_iter()
            .filter(|action| self.allows(*action))
    }
}

impl ShimState {
    pub(super) fn result_context(&self, index: usize) -> Option<ResultContext<'_>> {
        if self.bento_view {
            return None;
        }
        let (kind, title, path) = match self.rows.get(index) {
            Some(row) if matches!(row.role, OverlayRowRole::Item | OverlayRowRole::TopHit) => (
                row.kind.as_str(),
                row.title.as_str(),
                row.url.as_deref().unwrap_or(&row.icon_path),
            ),
            row if row.is_none() || row.is_some_and(|r| r.role == OverlayRowRole::QuickLaunch) => {
                // Uses the same feed-generation and identity checks as Enter.
                let path = self.gpui_pin_target(index)?;
                let item_index = row.map_or(Some(index), |r| r.result_index)?;
                let item = self.quick_launch_items.get(item_index)?;
                (item.kind.as_str(), item.title.as_str(), path)
            }
            _ => return None,
        };
        let app = kind == "app";
        let local = app || matches!(kind, "file" | "folder");
        let web = matches!(kind, "action" | "bookmark") && is_web_pin_target(path);
        if !local && !web {
            return None;
        }
        let pin_path = (app || web).then(|| self.gpui_pin_target(index)).flatten();
        // This runs under the UI snapshot lock: never probe the filesystem
        // or resolve an AppsFolder identity to decide whether a menu opens.
        let filesystem = local
            && !path.is_empty()
            && !crate::action_executor::is_non_filesystem_open_target(path);
        Some(ResultContext {
            title,
            path,
            pin_path,
            app,
            filesystem,
            // Library rows are not ordinary search/confirmation rows.
            uninstall_token: if app && self.app_library.is_none() {
                crate::uninstall_registry::context::cached_token(title, path)
            } else {
                None
            },
        })
    }

    pub(super) fn resolve_result_action(&self, req: ResultActionRequest) -> Option<OverlayEvent> {
        if !self.gpui_snapshot_is_current(req.rows_revision, &req.query) {
            return None;
        }
        let row = self.result_context(req.index)?;
        if !row.allows(req.action)
            || (matches!(
                req.action,
                ResultAction::Uninstall | ResultAction::ManagePackage
            ) && req.uninstall_revision != row.uninstall_revision())
        {
            return None;
        }
        use ResultAction::*;
        Some(match req.action {
            Open => OverlayEvent::SubmitGpui {
                rows_revision: req.rows_revision,
                row_index: req.index,
                query: req.query,
            },
            Pin | Unpin => OverlayEvent::SetGpuiResultPin {
                rows_revision: req.rows_revision,
                row_index: req.index,
                query: req.query,
                target: Arc::from(row.pin_path?),
                pinned: req.action == Pin,
                saved: None,
            },
            ManagePackage => OverlayEvent::ManagePackage {
                request: req,
                path: row.path.into(),
                token: row.uninstall_token?.1,
            },
            Uninstall => OverlayEvent::ContextUninstall(
                crate::uninstall_registry::context::ContextUninstall {
                    title: row.title.into(),
                    path: row.path.into(),
                    token: row.uninstall_token?.1,
                },
            ),
            action => {
                let name = match action {
                    RunAs => "runas",
                    OpenFolder => "openfolder",
                    CopyPath => "copypath",
                    _ => unreachable!(),
                };
                OverlayEvent::ContextAction(name.into(), row.title.into(), row.path.into())
            }
        })
    }
}
