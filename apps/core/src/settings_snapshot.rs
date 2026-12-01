use crate::config::{self, Config};
use crate::overlay_ipc_max_bytes;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Strict schema for the settings-page save payload. Unknown fields are
/// rejected (the page must not smuggle keys past review by adding them
/// to the cfg object), and every value is range-checked before it
/// touches `Config`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsSaveCfg {
    #[serde(default)]
    hotkey: Option<String>,
    #[serde(default, rename = "gridView")]
    grid_view: Option<bool>,
    #[serde(default, rename = "maxResults")]
    max_results: Option<u16>,
    #[serde(default, rename = "quickLaunchMaxItems")]
    quick_launch_max_items: Option<u8>,
    #[serde(default, rename = "quickLaunchAutoFill")]
    quick_launch_auto_fill: Option<bool>,
    #[serde(default, rename = "showFiles")]
    show_files: Option<bool>,
    #[serde(default, rename = "showFolders")]
    show_folders: Option<bool>,
    #[serde(default, rename = "launchAtStartup")]
    launch_at_startup: Option<bool>,
    #[serde(default, rename = "searchModeDefault")]
    search_mode_default: Option<String>,
    #[serde(default, rename = "searchDslEnabled")]
    search_dsl_enabled: Option<bool>,
    #[serde(default, rename = "webSearchProvider")]
    web_search_provider: Option<String>,
    #[serde(default, rename = "panelBackground")]
    panel_background: Option<String>,
    #[serde(default, rename = "viewMode")]
    view_mode: Option<String>,
    #[serde(default, rename = "discoveryRoots")]
    discovery_roots: Option<Vec<String>>,
    #[serde(default, rename = "voiceEnabled")]
    voice_enabled: Option<bool>,
    #[serde(default, rename = "voiceListenOnShow")]
    voice_listen_on_show: Option<bool>,
    #[serde(default, rename = "voiceModel")]
    voice_model: Option<String>,
    #[serde(default, rename = "voiceName")]
    voice_name: Option<String>,
    /// Only written when the page actually sends one. An empty string means
    /// "leave the stored key alone", because the page never receives the key
    /// back and would otherwise erase it on every save.
    #[serde(default, rename = "voiceApiKey")]
    voice_api_key: Option<String>,
    #[serde(default, rename = "voiceInputDevice")]
    voice_input_device: Option<String>,
    #[serde(default, rename = "voiceOutputDevice")]
    voice_output_device: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsSaveBody {
    #[serde(rename = "t")]
    tag: String,
    cfg: SettingsSaveCfg,
}

pub(crate) fn apply(base: &Config, raw: &str) -> Result<Config, String> {
    if raw.len() > overlay_ipc_max_bytes() {
        return Err(format!(
            "settings body exceeds {} bytes",
            overlay_ipc_max_bytes()
        ));
    }
    let body: SettingsSaveBody =
        serde_json::from_str(raw).map_err(|e| format!("bad settings save: {e}"))?;
    if body.tag != "save" {
        return Err("settings save must carry {\"t\":\"save\"}".into());
    }
    let cfg_obj = body.cfg;
    let mut cfg = base.clone();
    if let Some(hotkey) = cfg_obj.hotkey.as_deref() {
        cfg.hotkey = crate::settings::validate_hotkey(hotkey)
            .map_err(|e| format!("invalid hotkey: {e}"))?;
    }
    if let Some(v) = cfg_obj.grid_view {
        cfg.grid_view = v;
    }
    if let Some(v) = cfg_obj.max_results {
        crate::settings::validate_max_results(v)
            .map_err(|e| format!("invalid maxResults: {e}"))?;
        cfg.max_results = v;
    }
    if let Some(v) = cfg_obj.quick_launch_max_items {
        if !(3..=12).contains(&v) {
            return Err(format!(
                "quickLaunchMaxItems must be between 3 and 12, got {v}"
            ));
        }
        cfg.quick_launch.max_items = v;
    }
    if let Some(v) = cfg_obj.quick_launch_auto_fill {
        cfg.quick_launch.auto_fill = v;
    }
    if let Some(v) = cfg_obj.show_files {
        cfg.show_files = v;
    }
    if let Some(v) = cfg_obj.show_folders {
        cfg.show_folders = v;
    }
    if let Some(v) = cfg_obj.launch_at_startup {
        cfg.launch_at_startup = v;
    }
    if let Some(s) = cfg_obj.search_mode_default.as_deref() {
        cfg.search_mode_default = config::SearchMode::parse(s)
            .ok_or_else(|| format!("unknown searchModeDefault: {s:?}"))?;
    }
    if let Some(v) = cfg_obj.search_dsl_enabled {
        cfg.search_dsl_enabled = v;
    }
    if let Some(s) = cfg_obj.web_search_provider.as_deref() {
        cfg.web_search_provider = config::WebSearchProvider::parse(s)
            .ok_or_else(|| format!("unknown webSearchProvider: {s:?}"))?;
    }
    if let Some(s) = cfg_obj.panel_background.as_deref() {
        cfg.panel_background = config::PanelBackground::parse(s)
            .ok_or_else(|| format!("unknown panelBackground: {s:?}"))?;
    }
    if let Some(s) = cfg_obj.view_mode.as_deref() {
        cfg.view_mode =
            config::ViewMode::parse(s).ok_or_else(|| format!("unknown viewMode: {s:?}"))?;
    }
    if let Some(roots) = cfg_obj.discovery_roots.as_deref() {
        cfg.discovery_roots = normalize_discovery_roots(roots)?;
    }
    if let Some(v) = cfg_obj.voice_enabled {
        cfg.voice.enabled = v;
    }
    if let Some(v) = cfg_obj.voice_listen_on_show {
        cfg.voice.listen_on_show = v;
    }
    if let Some(model) = cfg_obj.voice_model.as_deref() {
        let model = model.trim();
        if !model.is_empty() {
            cfg.voice.model = model.to_string();
        }
    }
    if let Some(name) = cfg_obj.voice_name.as_deref() {
        let name = name.trim();
        if !name.is_empty() {
            cfg.voice.voice = name.to_string();
        }
    }
    if let Some(device) = cfg_obj.voice_input_device.as_deref() {
        cfg.voice.input_device = device.trim().trim_end_matches(" (default)").to_string();
    }
    if let Some(device) = cfg_obj.voice_output_device.as_deref() {
        cfg.voice.output_device = device.trim().trim_end_matches(" (default)").to_string();
    }
    if let Some(key) = cfg_obj.voice_api_key.as_deref() {
        // Blank means "unchanged": the page never sees the key, so an untouched
        // field must not clear it.
        if !key.trim().is_empty() {
            cfg.voice.api_key = key.trim().to_string();
        }
    }
    if cfg.voice.enabled && crate::voice::runtime::resolve_key(&cfg.voice).is_empty() {
        return Err(
            "voice is switched on but there is no API key: paste one, or set NEX_VOICE_API_KEY"
                .to_string(),
        );
    }
    crate::config::validate(&cfg).map_err(|e| format!("invalid settings: {e}"))?;
    Ok(cfg)
}

/// Validate roots coming from the settings page. Paths are kept as typed
/// (no `\\?\` canonicalisation) so the config stays readable.
pub(crate) fn normalize_discovery_roots(raw: &[String]) -> Result<Vec<PathBuf>, String> {
    if raw.is_empty() {
        return Err("at least one discovery root is required".into());
    }
    let mut roots = Vec::with_capacity(raw.len());
    let mut seen = HashSet::with_capacity(raw.len());
    for value in raw {
        // Explorer's "Copy as path" includes quotes; accept the paste as-is.
        let trimmed = value
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim();
        if trimmed.is_empty() {
            return Err("discovery root cannot be empty".into());
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return Err(format!(
                "discovery root must be an absolute folder path: {trimmed}"
            ));
        }
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("discovery root is not a folder: {trimmed}")),
            Err(error) => {
                return Err(format!("cannot read discovery root '{trimmed}': {error}"))
            }
        }
        if seen.insert(discovery_root_key(&path)) {
            roots.push(path);
        }
    }
    Ok(roots)
}

fn discovery_root_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches(['\\', '/']);
    trimmed.to_lowercase()
}

pub(crate) fn save(cfg: &Config) -> Result<(), String> {
    let path = std::path::PathBuf::from(&cfg.config_path);
    config::save_to_path(cfg, &path).map_err(|e| format!("{e}"))
}


pub(crate) fn build(cfg: &Config, theme: &str) -> String {
    serde_json::json!({
        "gridView": cfg.grid_view,
        "maxResults": cfg.max_results,
        "quickLaunchMaxItems": cfg.quick_launch.max_items,
        "quickLaunchAutoFill": cfg.quick_launch.auto_fill,
        "hotkey": cfg.hotkey,
        "theme": theme,
        "showFiles": cfg.show_files,
        "showFolders": cfg.show_folders,
        "launchAtStartup": cfg.launch_at_startup,
        "searchModeDefault": cfg.search_mode_default.as_str(),
        "searchDslEnabled": cfg.search_dsl_enabled,
        "webSearchProvider": cfg.web_search_provider.as_str(),
        "panelBackground": cfg.panel_background.as_str(),
        "viewMode": cfg.view_mode.as_str(),
        "discoveryRoots": cfg
            .discovery_roots
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        // The key itself never leaves the process: the page learns only whether
        // one is set.
        "voiceEnabled": cfg.voice.enabled,
        "voiceListenOnShow": cfg.voice.listen_on_show,
        "voiceModel": cfg.voice.model,
        "voiceName": cfg.voice.voice,
        "voiceKeySet": !crate::voice::runtime::resolve_key(&cfg.voice).is_empty(),
        "voiceInputDevice": cfg.voice.input_device,
        "voiceOutputDevice": cfg.voice.output_device,
        // The lists come from the machine, so the page offers what exists
        // rather than asking the user to spell a device name correctly.
        "audioInputs": crate::voice::audio::input_device_names(),
        "audioOutputs": crate::voice::audio::output_device_names(),
        "version": env!("CARGO_PKG_VERSION"),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `FIELDS` id the settings page sends on save, parsed from the
    /// embedded script so this test tracks the page as it ships.
    fn settings_page_field_ids() -> Vec<String> {
        let js = include_str!("../assets/settings.js");
        let start = js.find("const FIELDS = [").expect("FIELDS table");
        let end = start + js[start..].find("];").expect("FIELDS end");
        js[start..end]
            .lines()
            .filter_map(|line| line.trim().strip_prefix("[\""))
            .filter_map(|rest| rest.split('"').next())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn save_accepts_every_field_the_settings_page_sends() {
        // Write-only fields are in the page's field list so they are saved, but
        // deliberately absent from the snapshot: the API key is never sent back
        // to the page, so a round-trip test cannot expect to read it.
        const WRITE_ONLY: &[&str] = &["voiceApiKey"];
        let ids: Vec<String> = settings_page_field_ids()
            .into_iter()
            .filter(|id| !WRITE_ONLY.contains(&id.as_str()))
            .collect();
        assert!(ids.len() >= 5, "FIELDS parse found only {ids:?}");
        let snapshot: serde_json::Value =
            serde_json::from_str(&build(&Config::default(), "dark")).expect("snapshot json");
        let mut cfg = serde_json::Map::new();
        for id in &ids {
            let value = snapshot
                .get(id)
                .unwrap_or_else(|| panic!("settings page field `{id}` missing from the snapshot"));
            cfg.insert(id.clone(), value.clone());
        }
        let raw = serde_json::json!({ "t": "save", "cfg": cfg }).to_string();
        apply(&Config::default(), &raw)
            .unwrap_or_else(|e| panic!("save rejected a settings page field: {e}"));

        // And the write-only ones are still accepted on the way in.
        let raw = serde_json::json!({
            "t": "save",
            "cfg": { "voiceApiKey": "a-key-from-the-page" }
        })
        .to_string();
        let saved = apply(&Config::default(), &raw)
            .unwrap_or_else(|e| panic!("save rejected a write-only field: {e}"));
        assert_eq!(saved.voice.api_key, "a-key-from-the-page");
    }

    fn unique_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nex-settings-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn save_body(roots: &[String]) -> String {
        serde_json::json!({
            "t": "save",
            "cfg": { "discoveryRoots": roots },
        })
        .to_string()
    }

    #[test]
    fn save_replaces_discovery_roots() {
        let dir = unique_dir("roots");
        let base = Config::default();
        let updated = apply(&base, &save_body(&[dir.to_string_lossy().into_owned()]))
            .expect("an existing absolute folder is valid");
        assert_eq!(updated.discovery_roots, vec![dir.clone()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_rejects_empty_relative_and_missing_roots() {
        let base = Config::default();
        assert!(apply(&base, &save_body(&[])).is_err());
        assert!(apply(&base, &save_body(&[r"relative\folder".to_string()])).is_err());
        assert!(apply(
            &base,
            &save_body(&[r"Z:\definitely-missing-nex-test".to_string()])
        )
        .is_err());
    }

    #[test]
    fn save_deduplicates_roots() {
        let dir = unique_dir("dupe");
        let text = dir.to_string_lossy().into_owned();
        let updated = apply(&Config::default(), &save_body(&[text.clone(), text]))
            .expect("valid roots");
        assert_eq!(updated.discovery_roots.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_accepts_explorer_copy_as_path_quotes() {
        let dir = unique_dir("quoted");
        let quoted = format!("\"{}\"", dir.to_string_lossy());
        let updated =
            apply(&Config::default(), &save_body(&[quoted])).expect("quoted path is accepted");
        assert_eq!(updated.discovery_roots, vec![dir.clone()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_exposes_discovery_roots_to_the_page() {
        let dir = unique_dir("build");
        let mut cfg = Config::default();
        cfg.discovery_roots = vec![dir.clone()];
        let snapshot: serde_json::Value =
            serde_json::from_str(&build(&cfg, "dark")).expect("settings snapshot is JSON");
        assert_eq!(
            snapshot["discoveryRoots"][0].as_str(),
            Some(dir.to_string_lossy().as_ref())
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod voice_settings_tests {
    use super::*;

    fn body(voice: &str) -> String {
        serde_json::json!({"t": "save", "cfg": {"voiceEnabled": true, "voiceListenOnShow": true, "voiceApiKey": voice}}).to_string()
    }

    #[test]
    fn switching_voice_on_through_the_page_saves_and_requires_a_key() {
        let mut base = Config::default();
        base.voice.api_key.clear();
        // SAFETY: this test owns the variable for its duration.
        unsafe { std::env::remove_var("NEX_VOICE_API_KEY") };

        let error = apply(&base, &body("")).expect_err("no key means no voice");
        assert!(error.contains("API key"), "got: {error}");

        let saved = apply(&base, &body("page-key")).expect("a key makes it valid");
        assert!(saved.voice.enabled);
        assert!(saved.voice.listen_on_show);
        assert_eq!(saved.voice.api_key, "page-key");
    }

    #[test]
    fn a_blank_key_does_not_erase_the_stored_one() {
        let mut base = Config::default();
        base.voice.api_key = "stored".to_string();
        let saved = apply(&base, &body("")).expect("an untouched key field is fine");
        assert_eq!(saved.voice.api_key, "stored");
    }

    #[test]
    fn a_chosen_device_is_saved_without_the_default_marker() {
        let raw = serde_json::json!({
            "t": "save",
            "cfg": {
                "voiceInputDevice": "Microphone (USB Audio Device) (default)",
                "voiceOutputDevice": "Speakers (USB Audio Device)"
            }
        })
        .to_string();
        let saved = apply(&Config::default(), &raw).expect("device choices save");
        assert_eq!(saved.voice.input_device, "Microphone (USB Audio Device)");
        assert_eq!(saved.voice.output_device, "Speakers (USB Audio Device)");
    }

    #[test]
    fn the_page_is_offered_the_devices_that_exist() {
        let json = build(&Config::default(), "dark");
        // Whatever this machine has, the lists are present and are lists.
        assert!(json.contains("\"audioInputs\":["));
        assert!(json.contains("\"audioOutputs\":["));
    }

    #[test]
    fn the_page_is_told_whether_a_key_exists_but_never_gets_it() {
        let mut cfg = Config::default();
        cfg.voice.api_key = "secret-key".to_string();
        let json = build(&cfg, "dark");
        assert!(json.contains("\"voiceKeySet\":true"));
        assert!(!json.contains("secret-key"), "the key must not be sent to the page");
    }
}
