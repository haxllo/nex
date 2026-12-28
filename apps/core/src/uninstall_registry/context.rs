//! Result-menu removal is an identity check, not an uninstall search.
//! Never enumerate the registry, resolve links or collect packages while painting.
use super::{UninstallEntry, UninstallSource};
use crate::model::SearchItem;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Instant;

type Token = Arc<str>;
type Capabilities = HashMap<String, (String, Token)>;
#[derive(Default)]
struct Published {
    revision: u32,
    rows: Capabilities,
}

impl Published {
    fn replace(&mut self, rows: Capabilities) -> bool {
        if self.rows != rows {
            self.revision = self.revision.wrapping_add(1);
            self.rows = rows;
            return true;
        }
        false
    }

    fn get(&self, title: &str, path: &str) -> Option<(u32, Token)> {
        let (name, token) = self.rows.get(path)?;
        (name == title).then(|| (self.revision, Arc::clone(token)))
    }
}

#[cfg(target_os = "windows")]
static ON_CHANGE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

#[cfg(target_os = "windows")]
pub(crate) fn on_changed(callback: impl Fn() + Send + Sync + 'static) {
    let _ = ON_CHANGE.set(Box::new(callback));
}

#[cfg(target_os = "windows")]
fn notify_changed() {
    if let Some(callback) = ON_CHANGE.get() {
        callback();
    }
}

static CAPABILITIES: OnceLock<RwLock<Published>> = OnceLock::new();

/// Cheap in both renderers; a cold/missing/contended catalogue is not permission.
pub(crate) fn cached_token(title: &str, path: &str) -> Option<(u32, Token)> {
    if let Some(package) = store::cached(path) {
        return Some(package);
    }
    let state = CAPABILITIES.get()?.try_read().ok()?;
    state.get(title, path)
}

mod desktop;
pub(crate) mod store;

/// Owned by the existing index snapshot receiver (not the UI/render thread).
/// Keep only app identities from the published rows, never scan for apps here.
#[cfg(target_os = "windows")]
#[derive(Default)]
pub(crate) struct SnapshotApps {
    rows: HashMap<String, (String, String)>,
    dirty: bool,
    refreshed: Option<Instant>,
}

#[cfg(target_os = "windows")]
impl SnapshotApps {
    pub(crate) fn tracks(&self, id: &str) -> bool {
        self.rows.contains_key(id)
    }

    pub(crate) fn updates(&self, items: &[SearchItem]) -> Vec<(String, Option<(String, String)>)> {
        items
            .iter()
            .filter_map(|item| {
                if item.kind == "app" {
                    Some((
                        item.id.clone(),
                        Some((item.title.clone(), item.path.clone())),
                    ))
                } else if self.rows.contains_key(&item.id) {
                    Some((item.id.clone(), None))
                } else {
                    None
                }
            })
            .collect()
    }

    pub(crate) fn apply(
        &mut self,
        full: bool,
        updates: Vec<(String, Option<(String, String)>)>,
        removed: &[String],
    ) {
        if full {
            self.rows.clear();
            self.dirty = true;
        }
        for id in removed {
            self.dirty |= self.rows.remove(id).is_some();
        }
        for (id, row) in updates {
            if let Some(row) = row {
                if self.rows.get(&id) != Some(&row) {
                    self.rows.insert(id, row);
                    self.dirty = true;
                }
            } else {
                self.dirty |= self.rows.remove(&id).is_some();
            }
        }
    }

    pub(crate) fn publish_if_due(&mut self) {
        if !self.dirty
            && self
                .refreshed
                .is_none_or(|t| t.elapsed() < super::UNINSTALL_CACHE_TTL)
        {
            return;
        }
        store::warm_if_needed(self.rows.values().map(|(_, path)| path.as_str()));
        let mut next = Capabilities::new();
        if !self.rows.is_empty()
            && let Ok(entries) = super::load_registry_entries_cached_with(self.dirty)
            && let Some(system) = std::env::var_os("SystemRoot")
                .and_then(|dir| desktop::SystemRoot::new(&dir.to_string_lossy()))
        {
            let profiles: Vec<_> = entries.iter().map(desktop::Registration::new).collect();
            let roots = crate::app_target::known_folder_roots();
            for (title, path) in self.rows.values() {
                if let Some(launcher) = desktop::resolve(path, &roots)
                    && let Some(entry) = desktop::matching(&profiles, title, &launcher, &system)
                {
                    next.insert(
                        path.clone(),
                        (title.clone(), Arc::from(entry.token.as_str())),
                    );
                }
            }
        }
        let changed = CAPABILITIES
            .get_or_init(Default::default)
            .write()
            .is_ok_and(|mut published| published.replace(next));
        if changed {
            notify_changed();
        }
        self.dirty = false;
        self.refreshed = Some(Instant::now());
    }
}

/// Explicit clicks run on the runtime worker. Re-read registration and resolve
/// the original app again; a moved shortcut, removal or different registry key
/// cannot be turned into an uninstall of the new occupant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContextUninstall {
    pub(crate) title: String,
    pub(crate) path: String,
    pub(crate) token: Arc<str>,
}

#[cfg(target_os = "windows")]
impl ContextUninstall {
    fn fresh_entry(&self) -> Option<UninstallEntry> {
        let entries = super::load_registry_entries_cached_with(true).ok()?;
        let launcher = desktop::resolve(&self.path, &crate::app_target::known_folder_roots())?;
        let profiles: Vec<_> = entries.iter().map(desktop::Registration::new).collect();
        let system = desktop::SystemRoot::new(&std::env::var_os("SystemRoot")?.to_string_lossy())?;
        let entry = desktop::matching(&profiles, &self.title, &launcher, &system)?;
        (entry.token.as_str() == self.token.as_ref()).then(|| entry.clone())
    }

    pub(crate) fn confirmation_action(&self) -> Option<SearchItem> {
        self.fresh_entry()
            .as_ref()
            .map(super::uninstall_entry_to_action)
    }

    /// Only called by the existing explicit Confirm branch. Use the same
    /// verified record, not the typed-search/combined package cache.
    pub(crate) fn execute_confirmed(&self) -> Result<bool, String> {
        let entry = self
            .fresh_entry()
            .ok_or("This app no longer has a verified uninstaller.")?;
        super::execute_entry(&entry).map(|_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn product(name: &str, icon: &str) -> UninstallEntry {
        UninstallEntry {
            token: "registry:vendor:product".into(),
            display_name: name.into(),
            publisher: "Vendor".into(),
            uninstall_command: "registered-uninstaller".into(),
            fallback_uninstall_command: None,
            display_icon: icon.into(),
            install_location: String::new(),
            source: UninstallSource::Registry,
            no_remove: false,
            app_user_model_id: String::new(),
        }
    }

    fn matching_entry<'a>(
        entries: impl IntoIterator<Item = &'a UninstallEntry>,
        title: &str,
        raw: &str,
        system: &str,
    ) -> Option<&'a UninstallEntry> {
        let profiles: Vec<_> = entries
            .into_iter()
            .map(desktop::Registration::new)
            .collect();
        let launcher = desktop::test_executable(raw)?;
        desktop::matching(
            &profiles,
            title,
            &launcher,
            &desktop::SystemRoot::new(system)?,
        )
    }

    #[test]
    fn gpui_uninstall_requires_a_unique_registered_app_identity() {
        let entry = product("Editor", r#""C:\Program Files\Editor\editor.exe",0"#);
        let exe = r"C:\Program Files\Editor\Editor.exe";
        let system = r"C:\Windows";
        assert_eq!(
            matching_entry([&entry], "EDITOR", exe, system),
            Some(&entry)
        );
        assert!(matching_entry([&entry], "Editor", r"D:\portable\Editor.exe", system).is_none());
        assert!(matching_entry([&entry], "Edit", exe, system).is_none());
        assert!(matching_entry([&entry, &entry], "Editor", exe, system).is_none());
        let mut protected = entry.clone();
        protected.no_remove = true;
        assert!(matching_entry([&protected], "Editor", exe, system).is_none());
        let mut package = entry.clone();
        package.source = UninstallSource::Package;
        assert!(matching_entry([&package], "Editor", exe, system).is_none());
    }

    #[test]
    fn gpui_changed_registration_invalidates_an_open_menu_even_for_the_same_row() {
        let path = r"C:\apps\editor.exe";
        let record = |token: &str| {
            Capabilities::from([(path.to_owned(), ("Editor".into(), Arc::from(token)))])
        };
        let mut published = Published::default();
        published.replace(record("old-registration"));
        let (painted, _) = published.get("Editor", path).unwrap();
        published.replace(record("old-registration"));
        assert_eq!(published.get("Editor", path).unwrap().0, painted);
        published.replace(record("replacement-registration"));
        assert_ne!(published.get("Editor", path).unwrap().0, painted);
        assert!(published.get("Another app", path).is_none());
        published.replace(Capabilities::new());
        assert!(published.get("Editor", path).is_none());
    }

    #[test]
    fn gpui_system_and_unverifiable_rows_fail_closed_even_with_lookalike_registrations() {
        for (title, target) in [
            ("File Explorer", r"C:\Windows\Explorer.exe"),
            (
                "Settings",
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
            ),
            ("Windows Settings", "ms-settings:"),
            (
                "File Explorer",
                r"C:\Program Files\Vendor\..\..\Windows\explorer.exe",
            ),
        ] {
            let entry = product(title, target);
            assert!(matching_entry([&entry], title, target, r"C:\Windows").is_none());
        }
    }
}
