use crate::config::{self, Config};
use crate::overlay_ipc_max_bytes;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A completed save and Explorer's actual state are independent signals.
/// Only the legacy presenter needs a JS representation of these replies.
pub(crate) enum Feedback {
    DockStatus(&'static str),
    DockRestored(bool),
    Saved(Result<(), String>),
}

#[cfg(any(test, not(feature = "gpui-panel")))]
impl Feedback {
    pub(crate) fn web_json(&self) -> String {
        match self {
            Self::DockStatus(status) => serde_json::json!({"dockStatus":status}),
            Self::DockRestored(persisted) => serde_json::json!({"dockRestored":true,"persisted":persisted}),
            Self::Saved(Ok(())) => serde_json::json!({"saved":true}),
            Self::Saved(Err(error)) => serde_json::json!({"saved":false,"error":error}),
        }.to_string()
    }
}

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
    #[serde(default, rename = "barEnabled")]
    bar_enabled: Option<bool>,
    #[serde(default, rename = "dockEnabled")]
    dock_enabled: Option<bool>,
    #[serde(default, rename = "dockAutoHide")]
    dock_auto_hide: Option<bool>,
    #[serde(default, rename = "dockGlassDisplayCapture")]
    dock_glass_display_capture: Option<bool>,
    #[serde(default, rename = "launcherGlassDisplayCapture")]
    launcher_glass_display_capture: Option<bool>,
    #[serde(default, rename = "appbarGlassWindowCapture")]
    appbar_glass_window_capture: Option<bool>,
    #[serde(default, rename = "appbarGlassDisplayCapture")]
    appbar_glass_display_capture: Option<bool>,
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
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsSaveBody {
    #[serde(rename = "t")]
    tag: String,
    cfg: SettingsSaveCfg,
}

/// Preserve the *effective* old preference when AppBar changes. A dormant
/// saved gate must not become a Dock request after restarting the next day.
pub(crate) fn apply_desktop(base: &Config, raw: &str, dock_before: bool) -> Result<Config, String> {
    let mut updated = apply(base, raw)?;
    if updated.bar_enabled != base.bar_enabled
        && updated.dock_enabled.is_none()
        && updated.taskbar_gate_enabled
    {
        updated.dock_enabled = Some(dock_before);
        updated.taskbar_gate_enabled = false;
    }
    Ok(updated)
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
    if let Some(v) = cfg_obj.bar_enabled {
        cfg.bar_enabled = v;
    }
    if let Some(v) = cfg_obj.dock_enabled {
        cfg.dock_enabled = Some(v);
        cfg.taskbar_gate_enabled = false;
    }
    if let Some(v) = cfg_obj.dock_auto_hide {
        cfg.dock_auto_hide = v;
    }
    if let Some(v) = cfg_obj.dock_glass_display_capture {
        cfg.dock_glass_display_capture = v;
    }
    if let Some(v) = cfg_obj.launcher_glass_display_capture {
        cfg.launcher_glass_display_capture = v;
    }
    if let Some(v) = cfg_obj.appbar_glass_window_capture {
        cfg.appbar_glass_window_capture = v;
    }
    if let Some(v) = cfg_obj.appbar_glass_display_capture {
        cfg.appbar_glass_display_capture = v;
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

pub(crate) fn discovery_root_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches(['\\', '/']);
    trimmed.to_lowercase()
}

pub(crate) fn save(cfg: &Config) -> Result<(), String> {
    let path = std::path::PathBuf::from(&cfg.config_path);
    config::save_to_path(cfg, &path).map_err(|e| format!("{e}"))
}


#[cfg(any(test, not(feature = "gpui-panel")))]
pub(crate) fn build(cfg: &Config, theme: &str, dock_enabled: bool, dock_status: &str) -> String {
    serde_json::json!({
        "gridView": cfg.grid_view,
        "barEnabled": cfg.bar_enabled,
        "dockEnabled": dock_enabled,
        "dockStatus": dock_status,
        "dockAutoHide": cfg.dock_auto_hide,
        "dockGlassDisplayCapture": cfg.dock_glass_display_capture,
        "launcherGlassDisplayCapture": cfg.launcher_glass_display_capture,
        "appbarGlassWindowCapture": cfg.appbar_glass_window_capture,
        "appbarGlassDisplayCapture": cfg.appbar_glass_display_capture,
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
        "version": env!("CARGO_PKG_VERSION"),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_feedback_preserves_full_page_contract() {
        for (reply, expected) in [
            (Feedback::DockStatus("pending"), serde_json::json!({"dockStatus":"pending"})),
            (Feedback::DockRestored(false), serde_json::json!({"dockRestored":true,"persisted":false})),
            (Feedback::Saved(Ok(())), serde_json::json!({"saved":true})),
            (Feedback::Saved(Err("disk full".into())), serde_json::json!({"saved":false,"error":"disk full"})),
        ] {
            assert_eq!(serde_json::from_str::<serde_json::Value>(&reply.web_json()).unwrap(), expected);
        }
    }

    #[test]
    fn save_accepts_the_existing_settings_field_contract() {
        // Keep the existing snapshot/save keys valid without loading the
        // retired Settings page. Discovery roots have dedicated tests below.
        let ids = [
            "gridView",
            "barEnabled",
            "dockEnabled",
            "dockAutoHide",
            "showFiles",
            "showFolders",
            "launchAtStartup",
            "quickLaunchAutoFill",
            "maxResults",
            "quickLaunchMaxItems",
            "searchModeDefault",
            "panelBackground",
            "viewMode",
            "searchDslEnabled",
            "webSearchProvider",
        ];
        let snapshot: serde_json::Value =
            serde_json::from_str(&build(&Config::default(), "dark", false, "off"))
                .expect("snapshot json");
        let mut cfg = serde_json::Map::new();
        for id in ids {
            let value = snapshot
                .get(id)
                .unwrap_or_else(|| panic!("settings field `{id}` missing from the snapshot"));
            cfg.insert(id.to_owned(), value.clone());
        }
        let raw = serde_json::json!({ "t": "save", "cfg": cfg }).to_string();
        apply(&Config::default(), &raw)
            .unwrap_or_else(|e| panic!("save rejected a settings field: {e}"));
    }

    #[test]
    fn desktop_switches_are_independent_and_legacy_gate_is_not_a_ui_command() {
        let original = Config::default();
        assert!(!original.bar_enabled && !original.dock_enabled.unwrap_or(false));
        assert!(
            apply(
                &original,
                r#"{"t":"save","cfg":{"taskbarGateEnabled":true}}"#
            )
            .is_err()
        );
        for bar in [false, true] {
            for dock in [false, true] {
                let raw = serde_json::json!({"t":"save", "cfg":{
                    "barEnabled":bar, "dockEnabled":dock, "dockAutoHide":true
                }})
                .to_string();
                let next = apply(&original, &raw).unwrap();
                let view: serde_json::Value =
                    serde_json::from_str(&build(&next, "light", next.dock_enabled.unwrap(), "off"))
                        .unwrap();
                assert_eq!(view["dockEnabled"], dock);
                assert_eq!(view["barEnabled"], bar);
                assert_eq!(view["dockAutoHide"], true);
                assert!(view.get("taskbarGateEnabled").is_none());
                // An unrelated edit can't re-enable a restored taskbar.
                let saved = apply(&next, r#"{"t":"save","cfg":{"gridView":true}}"#).unwrap();
                assert_eq!(saved.dock_enabled, Some(dock));
                assert_eq!(saved.bar_enabled, bar);
            }
        }
    }

    #[test]
    fn explicit_off_round_trips_and_wins_over_an_old_gate() {
        let mut old = Config::default();
        old.taskbar_gate_enabled = true;
        old.dock_auto_hide = true;
        let disabled = apply(&old, r#"{"t":"save","cfg":{"dockEnabled":false}}"#).unwrap();
        let text = toml::to_string_pretty(&disabled).unwrap();
        assert!(text.contains("dock_enabled = false"));
        assert!(!text.contains("taskbar_gate_enabled"));
        let next: Config = toml::from_str(&text).unwrap();
        assert_eq!(next.dock_enabled, Some(false));
        assert!(next.dock_auto_hide);
    }

    // Only the HWND and pipe boundaries are faked. Drive the real strict
    // Settings decoder, atomic save, launch policy, presentation and lease.
    #[test]
    fn settings_save_starts_and_stops_a_guarded_dock_in_the_same_process() {
        use crate::overlay::shell_surface::{DockHost, DockPresentation, DockRenderer, DockSession, ShellMode};
        use std::cell::RefCell;
        use std::time::{Duration, Instant};

        #[derive(Default)]
        struct Host {
            view: RefCell<DockPresentation>,
            calls: RefCell<Vec<&'static str>>,
            hit: bool,
            worker_failed: bool,
        }
        impl DockHost for Host {
            fn configure_recovery(&self, on: bool) -> bool {
                self.calls
                    .borrow_mut()
                    .push(if on { "arm" } else { "disarm" });
                self.view.borrow_mut().recovery_button = on;
                true
            }
            fn show(&self, on: bool) -> bool {
                self.calls
                    .borrow_mut()
                    .push(if on { "show" } else { "hide" });
                if on {
                    self.view.borrow_mut().begin();
                } else {
                    self.view.borrow_mut().end();
                }
                true
            }
            fn fullscreen(&self) -> bool {
                false
            }
            fn launcher_open(&self) -> bool {
                false
            }
            fn near_edge(&self, _: bool) -> bool {
                false
            }
            fn recovery_fresh(&self) -> bool {
                let view = self.view.borrow();
                view.current()
                    .is_some_and(|epoch| view.accepts_recovery(epoch, self.hit))
            }
            fn escape_route(&self) -> crate::overlay::shell_surface::recovery::Access {
                crate::overlay::shell_surface::recovery::Access::Ready
            }
            fn send_lease(&mut self, enabled: bool) -> bool {
                self.calls
                    .borrow_mut()
                    .push(if enabled { "renew" } else { "release" });
                !self.worker_failed
            }
        }

        for gpui in [false, true] {
            let dir = unique_dir("desktop");
            let mut base = Config::default();
            base.config_path = dir.join("config.toml");
            let mode = ShellMode::from_startup(false, gpui, false, None);
            let plan = |cfg: &Config, single: bool| {
                mode.plan(
                    mode.requested(cfg.dock_enabled, cfg.taskbar_gate_enabled),
                    true,
                    || single,
                )
            };
            let mut live = DockSession::default();
            let mut host = Host::default();
            let t = Instant::now();
            let on =
                apply_desktop(&base, r#"{"t":"save","cfg":{"dockEnabled":true}}"#, false).unwrap();
            save(&on).unwrap();
            let saved: Config =
                toml::from_str(&std::fs::read_to_string(&base.config_path).unwrap()).unwrap();
            assert_eq!(saved.dock_enabled, Some(true));
            assert!(!saved.bar_enabled);
            assert_eq!(live.sync(plan(&on, true), false, t, &mut host), "waiting");
            assert_eq!(*host.calls.borrow(), ["arm", "show"]);
            let epoch = host.view.borrow().current().unwrap();
            host.view.borrow_mut().accept_frame(DockRenderer::WebView, epoch);
            assert_eq!(live.sync(plan(&on, true), false, t, &mut host), "waiting"); // unclickable
            host.hit = true;
            assert_eq!(live.sync(plan(&on, true), false, t, &mut host), "leased");
            assert_eq!(*host.calls.borrow(), ["arm", "show", "renew"]);
            host.hit = false;
            assert_eq!(live.sync(plan(&on, true), false, t, &mut host), "waiting");
            assert_eq!(host.calls.borrow().last(), Some(&"release"));
            host.hit = true;
            live.sync(plan(&on, true), false, t, &mut host);
            let off =
                apply_desktop(&on, r#"{"t":"save","cfg":{"dockEnabled":false}}"#, true).unwrap();
            save(&off).unwrap();
            assert_eq!(live.sync(plan(&off, true), false, t, &mut host), "off");
            assert!(
                host.calls
                    .borrow()
                    .ends_with(&["release", "hide", "disarm"])
            );
            assert!(!host.view.borrow_mut().accept_frame(DockRenderer::WebView, epoch));
            assert_eq!(live.sync(plan(&on, false), false, t, &mut host), "monitors");
            assert_eq!(live.sync(plan(&on, true), false, t, &mut host), "waiting");
            let epoch = host.view.borrow().current().unwrap();
            host.view.borrow_mut().accept_frame(DockRenderer::WebView, epoch);
            live.sync(plan(&on, true), false, t, &mut host);
            host.worker_failed = true;
            let later = t + Duration::from_secs(1);
            assert_eq!(
                live.sync(plan(&on, true), false, later, &mut host),
                "unavailable"
            );
            assert!(!live.shown());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn saving_appbar_alone_does_not_arm_a_dormant_legacy_gate_on_restart() {
        let mut base = Config::default();
        base.taskbar_gate_enabled = true;
        let next =
            apply_desktop(&base, r#"{"t":"save","cfg":{"barEnabled":true}}"#, false).unwrap();
        assert!(next.bar_enabled);
        assert_eq!(next.dock_enabled, Some(false));
        assert!(!next.taskbar_gate_enabled);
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
            serde_json::from_str(&build(&cfg, "dark", false, "off")).expect("settings snapshot is JSON");
        assert_eq!(
            snapshot["discoveryRoots"][0].as_str(),
            Some(dir.to_string_lossy().as_ref())
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
