//! The two variable-length settings are separate from the Copy projection.
//! A root id follows one visible row, not its old index after a removal.
use crate::config::Config;
use crate::settings_snapshot::discovery_root_key;
use std::path::Path;

#[derive(Clone, Debug)]
pub(super) struct Folder {
    pub id: usize,
    pub path: String,
}

#[derive(Clone, Default)]
pub(super) struct Extra {
    pub shortcut: String,
    pub folders: Vec<Folder>,
}

impl Extra {
    pub fn from_config(cfg: &Config) -> Self {
        let folders = cfg.discovery_roots.iter().enumerate().map(|(id, path)| Folder {
            id,
            path: path.to_string_lossy().into_owned(),
        }).collect();
        Self { shortcut: cfg.hotkey.clone(), folders }
    }

    fn paths(&self) -> impl Iterator<Item = &str> {
        self.folders.iter().map(|item| item.path.as_str())
    }

    pub fn folders_changed(&self, saved: &Self) -> bool {
        !self.paths().eq(saved.paths())
    }

    pub fn different(&self, saved: &Self) -> bool {
        self.shortcut != saved.shortcut || self.folders_changed(saved)
    }

    pub fn patch(&self, saved: &Self, fields: &mut serde_json::Map<String, serde_json::Value>) {
        if self.shortcut != saved.shortcut {
            fields.insert("hotkey".into(), self.shortcut.clone().into());
        }
        if self.folders_changed(saved) {
            fields.insert("discoveryRoots".into(), serde_json::json!(self.paths().collect::<Vec<_>>()));
        }
    }

    pub fn add(&mut self, text: &str, id: usize) -> Result<(), String> {
        let text = text.trim().trim_matches(|c| c == '"' || c == '\'').trim();
        let path = Path::new(text);
        if !path.is_absolute() || text.chars().any(char::is_control) {
            return Err("Choose an absolute folder path.".into());
        }
        let key = discovery_root_key(path);
        if self.paths().any(|old| discovery_root_key(Path::new(old)) == key) {
            return Err("That folder is already in the list.".into());
        }
        // Keep disk/network I/O out of the GPUI event handler. Save runs
        // normalize_discovery_roots on the runtime worker, including metadata.
        self.folders.push(Folder { id, path: text.into() });
        Ok(())
    }

    pub fn remove(&mut self, id: usize) -> bool {
        if self.folders.len() <= 1 { return false; }
        let Some(i) = self.folders.iter().position(|item| item.id == id) else { return false };
        self.folders.remove(i);
        true
    }
}
