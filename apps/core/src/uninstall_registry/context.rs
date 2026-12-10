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
    fn replace(&mut self, rows: Capabilities) {
        if self.rows != rows {
            self.revision = self.revision.wrapping_add(1);
            self.rows = rows;
        }
    }

    fn get(&self, title: &str, path: &str) -> Option<(u32, Token)> {
        let (name, token) = self.rows.get(path)?;
        (name == title).then(|| (self.revision, Arc::clone(token)))
    }
}

static CAPABILITIES: OnceLock<RwLock<Published>> = OnceLock::new();

/// Cheap in both renderers; a cold/missing/contended catalogue is not permission.
pub(crate) fn cached_token(title: &str, path: &str) -> Option<(u32, Token)> {
    let state = CAPABILITIES.get()?.try_read().ok()?;
    state.get(title, path)
}

fn display_executable(icon: &str) -> Option<String> {
    let mut path = icon.trim();
    if let Some((before, index)) = path.rsplit_once(',')
        && index.trim().parse::<i32>().is_ok()
    {
        path = before.trim();
    }
    let path = path.trim_matches('"').replace('/', "\\").to_lowercase();
    let bytes = path.as_bytes();
    (bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && &bytes[1..3] == b":\\"
        && path.ends_with(".exe")
        && !path.split('\\').any(|p| p == ".." || p == "."))
    .then_some(path)
}

fn matching_entry<'a>(
    candidates: impl IntoIterator<Item = &'a UninstallEntry>,
    title: &str,
    executable: &str,
    windows_dir: &str,
) -> Option<&'a UninstallEntry> {
    let path = display_executable(executable)?;
    // System executables (Explorer, Control Panel etc.) can be shared display
    // icons. A third-party registration pointing there does not own them.
    let system = windows_dir
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase();
    if system.is_empty()
        || path
            .strip_prefix(&system)
            .is_some_and(|rest| rest.starts_with('\\'))
    {
        return None;
    }
    let mut found = candidates.into_iter().filter(|e| {
        e.source == UninstallSource::Registry
            && !e.no_remove
            && !e.uninstall_command.trim().is_empty()
            && e.display_name.trim().eq_ignore_ascii_case(title.trim())
            && display_executable(&e.display_icon).as_deref() == Some(&path)
    });
    let entry = found.next()?;
    found.next().is_none().then_some(entry)
}

#[cfg(target_os = "windows")]
fn resolve_executable(path: &str, roots: &[(String, std::path::PathBuf)]) -> Option<String> {
    use std::path::Path;
    const APPS_FOLDER: &str = "shell:AppsFolder\\";
    let path = if let Some(id) = path
        .get(..APPS_FOLDER.len())
        .filter(|p| p.eq_ignore_ascii_case(APPS_FOLDER))
        .and_then(|prefix| path.strip_prefix(prefix))
    {
        if let Some((guid, tail)) = id.split_once('\\')
            && guid.starts_with('{')
        {
            let (_, root) = roots
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(guid))?;
            if !Path::new(tail)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return None;
            }
            root.join(tail).to_str()?.to_owned()
        } else {
            // Opaque AppUserModelIDs cannot be verified from a friendly name.
            id.to_owned()
        }
    } else {
        path.to_owned()
    };
    if !Path::new(&path).is_absolute() {
        return None;
    }
    if path
        .get(path.len().saturating_sub(4)..)
        .is_some_and(|e| e.eq_ignore_ascii_case(".lnk"))
    {
        let target = crate::discovery::resolve_shortcut_target_for_discovery(Path::new(&path))?;
        display_executable(&target)
    } else {
        display_executable(&path)
    }
}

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
        let mut next = Capabilities::new();
        if !self.rows.is_empty()
            && let Ok(entries) = super::load_registry_entries_cached_with(self.dirty)
            && let Some(windows_dir) = std::env::var_os("SystemRoot")
        {
            let mut by_name: HashMap<String, Vec<&UninstallEntry>> = HashMap::new();
            for entry in &entries {
                by_name
                    .entry(entry.display_name.trim().to_ascii_lowercase())
                    .or_default()
                    .push(entry);
            }
            let roots = crate::app_target::known_folder_roots();
            for (title, path) in self.rows.values() {
                let Some(entries) = by_name.get(&title.trim().to_ascii_lowercase()) else {
                    continue;
                };
                if let Some(exe) = resolve_executable(path, &roots)
                    && let Some(entry) = matching_entry(
                        entries.iter().copied(),
                        title,
                        &exe,
                        &windows_dir.to_string_lossy(),
                    )
                {
                    next.insert(
                        path.clone(),
                        (title.clone(), Arc::from(entry.token.as_str())),
                    );
                }
            }
        }
        if let Ok(mut snapshot) = CAPABILITIES.get_or_init(Default::default).write() {
            snapshot.replace(next);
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
        let exe = resolve_executable(&self.path, &crate::app_target::known_folder_roots())?;
        let system = std::env::var_os("SystemRoot")?;
        let entry = matching_entry(&entries, &self.title, &exe, &system.to_string_lossy())?;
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
        }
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
