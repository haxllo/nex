use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const APP_DISPLAY_NAME: &str = "Nex";
pub const LEGACY_APP_DISPLAY_NAME: &str = "SwiftFind";
fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

#[cfg(target_os = "windows")]
const APP_DIR_NAME_WINDOWS: &str = "Nex";
#[cfg(target_os = "windows")]
const LEGACY_APP_DIR_NAME_WINDOWS: &str = "SwiftFind";
const APP_DIR_NAME_UNIX: &str = "nex";
const LEGACY_APP_DIR_NAME_UNIX: &str = "swiftfind";
const CONFIG_FILE_NAME: &str = "config.toml";
/// Where an unreadable config is parked so it can be repaired by hand.
const CONFIG_INVALID_FILE_NAME: &str = "config.toml.invalid";
const LEGACY_CONFIG_FILE_NAME: &str = "config.json";

pub const CURRENT_CONFIG_VERSION: u32 = 29;
const LEGACY_IDLE_CACHE_TRIM_MS_V1: u32 = 1200;
const LEGACY_ACTIVE_MEMORY_TARGET_MB_V1: u16 = 80;
const TEMPLATE_REQUIRED_KEYS: &[&str] = &[
    "hotkey",
    "launch_at_startup",
    "max_results",
    "discovery_roots",
    "discovery_exclude_roots",
    "default_create_dir",
    "create_file_extensions",
    "create_actions_enabled",
    "open_url_in_default_browser",
    "url_tlds",
    "show_files",
    "show_folders",
    "search_mode_default",
    "search_dsl_enabled",
    "uninstall_actions_enabled",
    "web_search_provider",
    "web_search_custom_template",
    "clipboard_enabled",
    "clipboard_retention_minutes",
    "clipboard_exclude_sensitive_patterns",
    "plugins_enabled",
    "plugins_safe_mode",
    "game_mode_enabled",
    "grid_view",
    "panel_background",
    "view_mode",
    "plugin_paths",
    "idle_cache_trim_ms",
    "active_memory_target_mb",
    "ui_warm_release_ms",
    "index_max_items_per_query_seed",
    "discovery_max_depth",
    "file_discovery_backend",
];

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    #[default]
    All,
    Apps,
    Files,
    Folders,
    Actions,
    Clipboard,
}

impl SearchMode {
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "all" => Some(Self::All),
            "apps" | "app" => Some(Self::Apps),
            "files" | "file" => Some(Self::Files),
            "folders" | "folder" => Some(Self::Folders),
            "actions" | "action" => Some(Self::Actions),
            "clipboard" | "clip" => Some(Self::Clipboard),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Apps => "apps",
            Self::Files => "files",
            Self::Folders => "folders",
            Self::Actions => "actions",
            Self::Clipboard => "clipboard",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryBackend {
    #[default]
    Auto,
    Walkdir,
}

impl DiscoveryBackend {
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "auto" => Some(Self::Auto),
            "everything" | "everything64" | "everything32" => {
                warn_everything_backend_removed();
                Some(Self::Auto)
            }
            "walkdir" | "walk" => Some(Self::Walkdir),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Walkdir => "walkdir",
        }
    }
}

/// Existing configs may still say `everything`; keep them loading as `auto`.
impl<'de> Deserialize<'de> for DiscoveryBackend {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw)
            .ok_or_else(|| serde::de::Error::unknown_variant(&raw, &["auto", "walkdir"]))
    }
}

fn warn_everything_backend_removed() {
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        crate::logging::warn(
            "[nex] file_discovery_backend=everything is no longer supported; using \"auto\" (native discovery)",
        );
    });
}

/// Say which parser accepted the file, once per process.
///
/// A config that only parses as JSON or JSON5 is being rewritten as TOML on
/// this load, so the user should know where their old comments or quoting went
/// before they open the file and find it changed.
fn warn_legacy_config_format(format: ConfigFormat, path: &Path, backed_up: bool) {
    if !format.is_legacy() {
        return;
    }
    let fate = if backed_up {
        "a backup of the original is beside it"
    } else {
        "the file was left as-is"
    };
    crate::logging::warn(&format!(
        "[nex] {} was read as {} because it is not valid TOML; {fate}. TOML is the supported format.",
        path.display(),
        format.name()
    ));
}

#[cfg(test)]
mod discovery_backend_tests {
    use super::*;

    #[test]
    fn walkdir_survives_a_load_and_a_rebuild() {
        // The key is only useful if it is still there after the file is rewritten.
        let raw = "version = 28
file_discovery_backend = \"walkdir\"
";
        let (mut cfg, _format) = parse_text_with_format(raw).expect("parse");
        assert_eq!(cfg.file_discovery_backend, DiscoveryBackend::Walkdir);
        let _ = apply_migrations(&mut cfg, raw);
        assert_eq!(cfg.file_discovery_backend, DiscoveryBackend::Walkdir);
    }

    #[test]
    fn the_removed_index_caps_are_dropped_from_a_config() {
        // They never bounded discovery, so a file that still carries them is
        // rewritten once instead of keeping dead keys forever.
        let raw = "version = 28
index_max_items_total = 500000
index_max_items_per_root = 200000
";
        let (mut cfg, _format) = parse_text_with_format(raw).expect("parse");
        let changed = apply_migrations(&mut cfg, raw);
        assert!(changed, "a file with the dead caps must be rewritten");
        let encoded = toml::to_string_pretty(&cfg).expect("encode");
        assert!(!encoded.contains("index_max_items_total"));
        assert!(!encoded.contains("index_max_items_per_root"));
    }

#[test]
    fn user_template_persists_the_schema_version() {
        let dir = std::env::temp_dir().join(format!("nex-config-template-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("config.toml");
        let cfg = Config::default();
        write_user_template(&cfg, &path).expect("write template");
        let text = std::fs::read_to_string(&path).expect("read template");
        assert!(
            text.lines()
                .any(|line| line.trim() == format!("version = {CURRENT_CONFIG_VERSION}")),
            "the user template must persist the schema version"
        );
        let loaded = load(Some(&path)).expect("load template");
        assert_eq!(loaded.version, CURRENT_CONFIG_VERSION);
        let after = std::fs::read_to_string(&path).expect("read template after load");
        assert_eq!(text, after, "loading a complete template must not rewrite it");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parse_known_values() {
        assert_eq!(DiscoveryBackend::parse("auto"), Some(DiscoveryBackend::Auto));
        assert_eq!(
            DiscoveryBackend::parse("walkdir"),
            Some(DiscoveryBackend::Walkdir)
        );
    }

    #[test]
    fn removed_everything_values_map_to_auto() {
        for value in ["everything", "EVERYTHING", "everything64", "everything32"] {
            assert_eq!(DiscoveryBackend::parse(value), Some(DiscoveryBackend::Auto));
        }
    }

    #[test]
    fn parse_rejects_unknown() {
        assert_eq!(DiscoveryBackend::parse(""), None);
        assert_eq!(DiscoveryBackend::parse("foo"), None);
    }

    #[test]
    fn as_str_round_trip() {
        for v in [DiscoveryBackend::Auto, DiscoveryBackend::Walkdir] {
            assert_eq!(DiscoveryBackend::parse(v.as_str()), Some(v));
        }
    }

    #[test]
    fn default_is_auto() {
        assert_eq!(DiscoveryBackend::default(), DiscoveryBackend::Auto);
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchProvider {
    Duckduckgo,
    #[default]
    Google,
    Bing,
    Brave,
    Startpage,
    Ecosia,
    Yahoo,
    Custom,
}

impl WebSearchProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Duckduckgo => "DuckDuckGo",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Brave => "Brave",
            Self::Startpage => "Startpage",
            Self::Ecosia => "Ecosia",
            Self::Yahoo => "Yahoo",
            Self::Custom => "Custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "duckduckgo" | "duck" => Some(Self::Duckduckgo),
            "google" => Some(Self::Google),
            "bing" => Some(Self::Bing),
            "brave" => Some(Self::Brave),
            "startpage" => Some(Self::Startpage),
            "ecosia" => Some(Self::Ecosia),
            "yahoo" => Some(Self::Yahoo),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Duckduckgo => "duckduckgo",
            Self::Google => "google",
            Self::Bing => "bing",
            Self::Brave => "brave",
            Self::Startpage => "startpage",
            Self::Ecosia => "ecosia",
            Self::Yahoo => "yahoo",
            Self::Custom => "custom",
        }
    }
}

/// Voice control. Off until a key is present and the user turns it on.
///
/// The key lives here rather than in a keyring because the whole config file is
/// already the app's single secret-bearing document, and a second store would be
/// a second thing to lose. It is never written into the template.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct VoiceConfig {
    pub enabled: bool,
    /// A Live API model. The free tier is what this targets, so the default is
    /// the cheapest native-audio model rather than the newest name.
    pub model: String,
    /// A prebuilt Gemini voice name.
    pub voice: String,
    /// Empty means "read NEX_VOICE_API_KEY, and if that is empty, stay off".
    pub api_key: String,
    /// Empty means "the system default input".
    pub input_device: String,
    /// Empty means "the system default output".
    pub output_device: String,
    /// Close the session after this long with nothing said, so an idle Nex does
    /// not hold a paid stream open.
    pub idle_close_secs: u32,
    /// Open the microphone every time the panel appears, so talking needs no
    /// keypress. Off by default: an app that starts listening the moment it is
    /// opened has to be a choice, not a surprise.
    pub listen_on_show: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: "gemini-live-2.5-flash-native-audio".to_string(),
            voice: "Charon".to_string(),
            api_key: String::new(),
            input_device: String::new(),
            output_device: String::new(),
            idle_close_secs: 120,
            listen_on_show: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct QuickLaunchConfig {
    /// Target maximum for Quick Launch auto-filled items. User-pinned items
    /// are always included, even when they exceed this count.
    pub max_items: u8,
    /// Apps pinned by the user — always appear first, in this order.
    /// Stored as app paths (stable identifiers).
    pub pinned: Vec<String>,
    /// Auto-fill remaining slots from usage data.
    pub auto_fill: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebBookmark {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub icon_path: String,
}

impl WebBookmark {
    pub fn new(title: impl Into<String>, url: impl Into<String>) -> Result<Self, String> {
        let title = title.into().trim().to_string();
        if title.is_empty() {
            return Err("bookmark title is required".into());
        }
        let url = normalize_bookmark_url(&url.into())?;
        Ok(Self {
            title,
            url,
            icon_path: String::new(),
        })
    }
}

pub fn normalize_bookmark_url(input: &str) -> Result<String, String> {
    let value = input.trim();
    // Filesystem paths are not bookmarks. `url::Url` happily parses
    // "C:\Program Files\App\app.exe" as https://c/Program%20Files/..., which
    // silently turned an app pin into a bogus web bookmark and left the app
    // itself unpinned.
    if value.contains('\\') || value.as_bytes().get(1) == Some(&b':') {
        return Err("not a bookmark URL".into());
    }
    let with_scheme = if value.contains("://") {
        value.to_string()
    } else {
        format!("https://{value}")
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|_| "invalid bookmark URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("bookmark URL must use http or https".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("bookmark URL must not include credentials".into());
    }
    Ok(parsed.to_string())
}

impl Default for QuickLaunchConfig {
    fn default() -> Self {
        Self {
            max_items: 6,
            pinned: Vec::new(),
            // The idle panel is the expanded browse view: with nothing
            // typed it should show the apps the user actually opens.
            auto_fill: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PanelBackground {
    /// Live refraction over the captured desktop.
    Glass,
    /// The same backdrop capture and the same silhouette, with the lens
    /// stages switched off: a frosted, tinted sheet of the desktop behind the
    /// panel. Corners come from the shared `CORNER_RADIUS` mask, so an acrylic
    /// panel and a glass one have the same outline.
    Acrylic,
    #[default]
    Black,
    White,
}

impl PanelBackground {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "glass" | "transparent" | "liquid" => Some(Self::Glass),
            "acrylic" | "blur" | "frosted" | "translucent" => Some(Self::Acrylic),
            "black" | "dark" => Some(Self::Black),
            "white" | "light" => Some(Self::White),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glass => "glass",
            Self::Acrylic => "acrylic",
            Self::Black => "black",
            Self::White => "white",
        }
    }

    /// Opaque modes paint solid and park the glass layer. Acrylic is not one:
    /// it is drawn by the same GPU layer as glass, just without the lens.
    pub fn is_opaque(self) -> bool {
        matches!(self, Self::Black | Self::White)
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    /// 60px search bar when idle; the results view appears once you type.
    #[default]
    Compact,
    /// Idle shows the Quick Launch / recent-apps feed with tabs and preview.
    Expanded,
}

impl ViewMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "compact" | "bar" | "minimal" => Some(Self::Compact),
            "expanded" | "full" | "feed" => Some(Self::Expanded),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Expanded => "expanded",
        }
    }

    /// Only the expanded view fills the idle panel with apps.
    pub fn shows_idle_feed(self) -> bool {
        matches!(self, Self::Expanded)
    }
}

/// Read a user-editable enum value without refusing the whole file.
///
/// The value can come from a build newer than this one (a panel background it has
/// since added), from a hand edit, or from an option that was renamed. serde's
/// derived deserializer fails the entire document for that one string, and
/// `config::load` hands the failure up to a process that exits with one log line
/// and no window: the user sees Nex refuse to launch and has no way to undo a
/// setting they cannot reach. An unknown value falls back to the field's default
/// and says so instead.
fn lenient_enum<'de, D, T>(
    deserializer: D,
    field: &'static str,
    parse: fn(&str) -> Option<T>,
) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default,
{
    let raw = String::deserialize(deserializer)?;
    Ok(match parse(&raw) {
        Some(value) => value,
        None => {
            crate::logging::warn(&format!(
                "[nex] config: {field} = {raw:?} is not a value this build knows; using the default"
            ));
            T::default()
        }
    })
}

impl<'de> Deserialize<'de> for SearchMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        lenient_enum(deserializer, "search_mode", Self::parse)
    }
}

impl<'de> Deserialize<'de> for PanelBackground {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        lenient_enum(deserializer, "panel_background", Self::parse)
    }
}

impl<'de> Deserialize<'de> for WebSearchProvider {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        lenient_enum(deserializer, "web_search_provider", Self::parse)
    }
}

impl<'de> Deserialize<'de> for ViewMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        lenient_enum(deserializer, "view_mode", Self::parse)
    }
}

#[cfg(test)]
mod view_mode_tests {
    use super::*;
    #[test]
    fn parses_and_defaults_to_compact() {
        assert_eq!(ViewMode::parse("Compact"), Some(ViewMode::Compact));
        assert_eq!(ViewMode::parse(" expanded "), Some(ViewMode::Expanded));
        assert_eq!(ViewMode::parse("neon"), None);
        assert_eq!(ViewMode::default(), ViewMode::Compact);
        // Only the expanded view fills the idle panel with apps.
        assert!(!ViewMode::Compact.shows_idle_feed());
        assert!(ViewMode::Expanded.shows_idle_feed());
    }

    #[test]
    fn section_bool_reads_the_removed_switch() {
        let raw = "grid_view = true\n[quick_launch]\nenabled = false\nmax_items = 9\n\n[web]\nenabled = true\n";
        assert_eq!(raw_section_bool(raw, "quick_launch", "enabled"), Some(false));
        assert_eq!(raw_section_bool(raw, "web", "enabled"), Some(true));
        assert_eq!(raw_section_bool(raw, "missing", "enabled"), None);
    }
}

#[cfg(test)]
mod bookmark_url_tests {
    use super::*;

    #[test]
    fn accepts_real_urls() {
        assert_eq!(
            normalize_bookmark_url("example.com").unwrap(),
            "https://example.com/"
        );
        assert_eq!(
            normalize_bookmark_url("https://nexapp.live/x").unwrap(),
            "https://nexapp.live/x"
        );
    }

    #[test]
    fn rejects_filesystem_paths() {
        // Pinning an app posts its path; treating that as a URL created a
        // phantom bookmark and left the app unpinned.
        assert!(normalize_bookmark_url(r"C:\Program Files\App\app.exe").is_err());
        assert!(normalize_bookmark_url(r"C:/Program Files/App/app.exe").is_err());
        assert!(normalize_bookmark_url(r"\\server\share\app.exe").is_err());
    }
}

#[cfg(test)]
mod panel_background_tests {
    use super::*;

    #[test]
    fn parse_known_values() {
        assert_eq!(PanelBackground::parse("glass"), Some(PanelBackground::Glass));
        assert_eq!(PanelBackground::parse("Acrylic"), Some(PanelBackground::Acrylic));
        assert_eq!(PanelBackground::parse("Black"), Some(PanelBackground::Black));
        assert_eq!(PanelBackground::parse("WHITE"), Some(PanelBackground::White));
    }

    #[test]
    fn parse_rejects_unknown() {
        assert_eq!(PanelBackground::parse(""), None);
        assert_eq!(PanelBackground::parse("neon"), None);
    }

    #[test]
    fn as_str_round_trip() {
        for v in [
            PanelBackground::Glass,
            PanelBackground::Acrylic,
            PanelBackground::Black,
            PanelBackground::White,
        ] {
            assert_eq!(PanelBackground::parse(v.as_str()), Some(v));
        }
    }

    /// Acrylic is drawn by the GPU layer, not painted opaque. Reporting it as
    /// opaque parks the renderer and leaves the panel solid (CIQ-294).
    #[test]
    fn only_black_and_white_are_opaque() {
        assert!(!PanelBackground::Glass.is_opaque());
        assert!(!PanelBackground::Acrylic.is_opaque());
        assert!(PanelBackground::Black.is_opaque());
        assert!(PanelBackground::White.is_opaque());
    }

    #[test]
    fn default_is_black() {
        assert_eq!(PanelBackground::default(), PanelBackground::Black);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub max_results: u16,
    pub index_db_path: PathBuf,
    pub config_path: PathBuf,
    pub discovery_roots: Vec<PathBuf>,
    pub discovery_exclude_roots: Vec<PathBuf>,
    pub default_create_dir: PathBuf,
    pub create_file_extensions: Vec<String>,
    pub create_actions_enabled: bool,
    pub open_url_in_default_browser: bool,
    pub url_tlds: Vec<String>,
    pub show_files: bool,
    pub show_folders: bool,
    pub hotkey: String,
    pub launch_at_startup: bool,
    pub hotkey_help: String,
    pub hotkey_recommended: Vec<String>,
    pub search_mode_default: SearchMode,
    pub search_dsl_enabled: bool,
    pub uninstall_actions_enabled: bool,
    pub web_search_provider: WebSearchProvider,
    pub web_search_custom_template: String,
    pub clipboard_enabled: bool,
    pub clipboard_retention_minutes: u32,
    pub clipboard_exclude_sensitive_patterns: Vec<String>,
    pub file_discovery_backend: DiscoveryBackend,
    pub plugins_enabled: bool,
    pub plugin_paths: Vec<PathBuf>,
    pub plugins_safe_mode: bool,
    pub game_mode_enabled: bool,
    pub grid_view: bool,
    pub panel_background: PanelBackground,
    /// Compact (bar-only when idle) or expanded (idle app feed).
    pub view_mode: ViewMode,
    pub idle_cache_trim_ms: u32,
    pub active_memory_target_mb: u16,
    /// How long (ms) the WebView stays resident after the overlay is
    /// hidden before being torn down to free memory (warm-then-release).
    pub ui_warm_release_ms: u32,
    pub index_max_items_per_query_seed: u32,
    /// Maximum directory depth walked below each discovery root; 0 = unlimited.
    pub discovery_max_depth: u32,
    /// Quick Launch settings for idle-state app launcher.
    pub quick_launch: QuickLaunchConfig,
    pub voice: VoiceConfig,
    pub web_bookmarks: Vec<WebBookmark>,
}

impl Default for Config {
    fn default() -> Self {
        let app_dir = stable_app_data_dir();
        let config_path = app_dir.join(CONFIG_FILE_NAME);
        Self {
            version: CURRENT_CONFIG_VERSION,
            max_results: 20,
            index_db_path: app_dir.join("index.sqlite3"),
            config_path,
            discovery_roots: default_discovery_roots(),
            discovery_exclude_roots: default_discovery_exclude_roots(),
            default_create_dir: PathBuf::new(),
            create_file_extensions: vec![
                "txt".to_string(), "md".to_string(), "py".to_string(), "ps1".to_string(),
                "bat".to_string(), "cmd".to_string(), "js".to_string(), "ts".to_string(),
                "json".to_string(), "yaml".to_string(), "yml".to_string(), "toml".to_string(),
                "ini".to_string(), "cfg".to_string(), "log".to_string(), "csv".to_string(),
                "html".to_string(), "css".to_string(),
            ],
            create_actions_enabled: true,
            open_url_in_default_browser: true,
            url_tlds: vec![
                "com".to_string(), "net".to_string(), "org".to_string(), "io".to_string(),
                "dev".to_string(), "ai".to_string(), "gg".to_string(), "xyz".to_string(),
                "me".to_string(), "app".to_string(), "co".to_string(), "uk".to_string(),
                "de".to_string(), "fr".to_string(), "jp".to_string(), "cn".to_string(),
                "ru".to_string(), "in".to_string(), "br".to_string(), "ca".to_string(),
                "au".to_string(), "nz".to_string(), "tv".to_string(), "cc".to_string(),
                "biz".to_string(), "info".to_string(), "pro".to_string(), "name".to_string(),
                "edu".to_string(), "gov".to_string(), "us".to_string(), "eu".to_string(),
            ],
            show_files: true,
            show_folders: true,
            hotkey: "Win".to_string(),
            launch_at_startup: true,
            hotkey_help: format!(
                "Set `hotkey` as Modifier+Key (example: Ctrl+Space or Win alone), then restart {APP_DISPLAY_NAME}."
            ),
            hotkey_recommended: vec![
                "Win".to_string(),
                "Ctrl+Space".to_string(),
                "Ctrl+Shift+Space".to_string(),
                "Ctrl+Alt+Space".to_string(),
                "Win+Shift+F1".to_string(),
                "Win+Shift+F2".to_string(),
                "Ctrl+Shift+P".to_string(),
            ],
            search_mode_default: SearchMode::All,
            search_dsl_enabled: true,
            uninstall_actions_enabled: true,
            web_search_provider: WebSearchProvider::Google,
            web_search_custom_template: String::new(),
            clipboard_enabled: true,
            clipboard_retention_minutes: 8 * 60,
            clipboard_exclude_sensitive_patterns: vec![
                "password".to_string(),
                "passcode".to_string(),
                "otp".to_string(),
                "token".to_string(),
                "secret".to_string(),
                "apikey".to_string(),
                "api_key".to_string(),
            ],
            file_discovery_backend: DiscoveryBackend::Auto,
            plugins_enabled: true,
            plugin_paths: vec![app_dir.join("plugins")],
            plugins_safe_mode: true,
            game_mode_enabled: false,
            grid_view: false,
            panel_background: PanelBackground::Glass,
            view_mode: ViewMode::Compact,
            idle_cache_trim_ms: 900,
            active_memory_target_mb: 72,
            ui_warm_release_ms: 5_000,
            index_max_items_per_query_seed: 5_000,
            discovery_max_depth: 0,
            quick_launch: QuickLaunchConfig::default(),
            web_bookmarks: Vec::new(),
            voice: VoiceConfig::default(),
        }
    }
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(String),
    Validation(String),
}

impl Display for ConfigError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "io error: {error}"),
            Self::Parse(error) => write!(f, "parse error: {error}"),
            Self::Validation(error) => write!(f, "validation error: {error}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<std::io::Error> for ConfigError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for ConfigError {
    fn from(value: serde_json::Error) -> Self {
        Self::Parse(value.to_string())
    }
}

pub fn stable_app_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(preferred) = windows_app_data_dir(APP_DIR_NAME_WINDOWS) {
            return migrate_legacy_app_data_dir(
                preferred,
                windows_app_data_dir(LEGACY_APP_DIR_NAME_WINDOWS),
            );
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(preferred) = unix_app_data_dir(APP_DIR_NAME_UNIX) {
            return migrate_legacy_app_data_dir(
                preferred,
                unix_app_data_dir(LEGACY_APP_DIR_NAME_UNIX),
            );
        }
    }

    std::env::temp_dir().join(APP_DIR_NAME_UNIX)
}

pub fn stable_config_path() -> PathBuf {
    stable_app_data_dir().join(CONFIG_FILE_NAME)
}

fn stable_legacy_config_paths() -> Vec<PathBuf> {
    let current_dir = stable_app_data_dir();
    let mut paths = vec![current_dir.join(LEGACY_CONFIG_FILE_NAME)];

    #[cfg(target_os = "windows")]
    {
        if let Some(legacy_dir) = windows_app_data_dir(LEGACY_APP_DIR_NAME_WINDOWS) {
            if legacy_dir != current_dir {
                paths.push(legacy_dir.join(LEGACY_CONFIG_FILE_NAME));
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(legacy_dir) = unix_app_data_dir(LEGACY_APP_DIR_NAME_UNIX) {
            if legacy_dir != current_dir {
                paths.push(legacy_dir.join(LEGACY_CONFIG_FILE_NAME));
            }
        }
    }

    paths.sort();
    paths.dedup();
    paths
}

fn is_toml_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("toml"))
        .unwrap_or(false)
}

/// Load the config for a session start, and never let an unreadable file end the
/// process.
///
/// A config that cannot be parsed or validated is kept beside the original as
/// `config.toml.invalid` and the session runs on defaults. Starting on defaults is
/// recoverable, and the panel is reachable; exiting is not, because the only trace
/// is a log line nobody reads while the app appears to refuse to launch. The user
/// can copy the quarantined file back once whatever it got wrong is fixed.
pub fn load_for_startup(path: Option<&Path>) -> (Config, Option<String>) {
    let resolved = path
        .map(Path::to_path_buf)
        .unwrap_or_else(stable_config_path);
    match load(path) {
        Ok(config) => (config, None),
        Err(error) => {
            // The unreadable file is kept whatever happens next, so nothing is
            // lost before the backups are tried.
            let quarantined = quarantine_unreadable(&resolved);
            let kept_as = quarantined
                .as_ref()
                .map(|aside| format!("kept as {}", aside.display()))
                .unwrap_or_else(|| "not moved".to_string());

            // Every write keeps a backup, so a working file is usually one save
            // behind. Falling back to it beats resetting the user to defaults, and
            // this is the offer those backups never had.
            if let Some(backup) = latest_backup(&resolved) {
                if let Ok(mut config) = load(Some(&backup)) {
                    config.config_path = resolved.clone();
                    if std::fs::copy(&backup, &resolved).is_ok() {
                        crate::logging::warn(&format!(
                            "[nex] config could not be read ({error}); {kept_as}, restored {}",
                            backup.display()
                        ));
                        return (
                            config,
                            Some(format!(
                                "Your settings could not be read. Restored the last backup, {}.",
                                backup
                                    .file_name()
                                    .map(|name| name.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "config backup".to_string())
                            )),
                        );
                    }
                }
            }

            crate::logging::warn(&format!(
                "[nex] config could not be read ({error}); {kept_as} and starting with default settings"
            ));
            (
                default_for_path(&resolved),
                Some(format!(
                    "Your settings could not be read, so Nex started with defaults. The old file is beside it as {}.",
                    CONFIG_INVALID_FILE_NAME
                )),
            )
        }
    }
}

/// The newest settings backup beside `path`, either the timestamped copy every
/// save writes (`config.backup-<secs>.toml`) or the one a migration writes
/// (`config.v<N>-backup-<secs>.<ext>`).
pub fn latest_backup(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let mut newest: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let is_backup = (name.starts_with("config.backup-") && name.ends_with(".toml"))
            || (name.starts_with("config.v") && name.contains("-backup-"));
        if !is_backup {
            continue;
        }
        // The filename carries the write time, and two backups written inside the
        // same second have identical mtimes, so the stamp in the name decides.
        let stamp = name
            .rsplit_once('-')
            .and_then(|(_, rest)| rest.split('.').next())
            .and_then(|digits| digits.parse::<u64>().ok())
            .or_else(|| {
                entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|delta| delta.as_secs())
            });
        let Some(stamp) = stamp else { continue };
        if newest.as_ref().is_none_or(|(best, _)| stamp > *best) {
            newest = Some((stamp, entry.path()));
        }
    }
    newest.map(|(_, path)| path)
}

/// Move an unreadable config out of the way so the session can write a fresh one
/// and the original is still there to repair. Returns where it went.
fn quarantine_unreadable(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let aside = path.with_file_name(CONFIG_INVALID_FILE_NAME);
    std::fs::rename(path, &aside).ok().map(|_| aside)
}

pub fn load(path: Option<&Path>) -> Result<Config, ConfigError> {
    let resolved_path = path
        .map(Path::to_path_buf)
        .unwrap_or_else(stable_config_path);

    if !resolved_path.exists() {
        if path.is_none() {
            if let Some(legacy_path) = stable_legacy_config_paths()
                .into_iter()
                .find(|candidate| candidate.exists())
            {
                let raw = std::fs::read_to_string(&legacy_path)?;
                let (mut cfg, format) = parse_text_with_format(&raw).map_err(|e| {
                    ConfigError::Parse(format!("Error in {}: {e}", legacy_path.display()))
                })?;
                let source_version = cfg.version;
                cfg.config_path = resolved_path.clone();

                if cfg.index_db_path.as_os_str().is_empty() {
                    cfg.index_db_path = resolved_path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join("index.sqlite3");
                }

                let original_cfg = cfg.clone();
                let mut should_persist_migration = apply_migrations(&mut cfg, &raw);
                should_persist_migration |= rewrite_managed_paths_to_current_app_dir(&mut cfg);
                // A legacy-format file is rewritten even when no field changed:
                // the point is to stop reading a format the docs do not describe.
                should_persist_migration |= format.is_legacy();
                validate(&cfg).map_err(ConfigError::Validation)?;
                if should_persist_migration && cfg != original_cfg {
                    persist_migrated_config(
                        &cfg,
                        &resolved_path,
                        &raw,
                        source_version,
                        &legacy_path,
                    )?;
                    warn_legacy_config_format(format, &legacy_path, true);
                } else {
                    warn_legacy_config_format(format, &legacy_path, false);
                }
                return Ok(cfg);
            }
        }

        let cfg = default_for_path(&resolved_path);
        validate(&cfg).map_err(ConfigError::Validation)?;
        return Ok(cfg);
    }

    let raw = std::fs::read_to_string(&resolved_path)?;
    let (mut cfg, format) = parse_text_with_format(&raw).map_err(|e| {
        ConfigError::Parse(format!("Error in {}: {e}", resolved_path.display()))
    })?;
    let source_version = cfg.version;
    cfg.config_path = resolved_path.clone();

    if cfg.index_db_path.as_os_str().is_empty() {
        cfg.index_db_path = resolved_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("index.sqlite3");
    }

    let original_cfg = cfg.clone();
    let mut should_persist_migration = apply_migrations(&mut cfg, &raw);
    should_persist_migration |= rewrite_managed_paths_to_current_app_dir(&mut cfg);
    // Rewrite a legacy-format file even when no field changed, so the user ends
    // up on TOML instead of being silently served JSON5 indefinitely.
    should_persist_migration |= format.is_legacy();
    validate(&cfg).map_err(ConfigError::Validation)?;
    // Only rewrite when the migration actually changed the config. A missing
    // template key alone must not trigger a write: the mtime change would
    // make the config watcher reload and rewrite forever.
    if should_persist_migration && cfg != original_cfg {
        persist_migrated_config(&cfg, &resolved_path, &raw, source_version, &resolved_path)?;
        warn_legacy_config_format(format, &resolved_path, true);
    } else {
        warn_legacy_config_format(format, &resolved_path, false);
    }
    Ok(cfg)
}

pub fn save(cfg: &Config) -> Result<(), ConfigError> {
    save_to_path(cfg, &cfg.config_path)
}

pub fn save_to_path(cfg: &Config, path: &Path) -> Result<(), ConfigError> {
    validate(cfg).map_err(ConfigError::Validation)?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if path.exists() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Some(parent) = path.parent() {
            let backup_path = parent.join(format!("config.backup-{}.toml", stamp));
            let _ = std::fs::copy(path, &backup_path);
        }
    }

    let encoded = if is_toml_path(path) {
        toml::to_string_pretty(cfg)
            .map_err(|error| ConfigError::Parse(format!("toml encode error: {error}")))?
    } else {
        serde_json::to_string_pretty(cfg)?
    };
    write_atomic(path, &encoded)?;

    if let Some(parent) = path.parent() {
        if let Ok(entries) = std::fs::read_dir(parent) {
            let mut backups: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("config.backup-")
                })
                .collect();
            backups.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
            for entry in backups.iter().take(backups.len().saturating_sub(5)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    Ok(())
}

pub fn write_user_template(cfg: &Config, path: &Path) -> Result<(), ConfigError> {
    validate(cfg).map_err(ConfigError::Validation)?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    write_user_template_toml(cfg, path)
}

fn write_user_template_toml(cfg: &Config, path: &Path) -> Result<(), ConfigError> {
    let roots_section = toml_path_array_section(&cfg.discovery_roots);
    let excluded_roots_section = toml_path_array_section(&cfg.discovery_exclude_roots);
    let plugin_paths_section = toml_path_array_section(&cfg.plugin_paths);
    let clipboard_patterns_section =
        toml_string_array_section(&cfg.clipboard_exclude_sensitive_patterns);

    let mut text = String::new();
    text.push_str("# Nex config (TOML format).\n");
    text.push_str("#\n");
    text.push_str("# How to use this file:\n");
    text.push_str("# - Edit values and save.\n");
    text.push_str("# - Most settings apply automatically within about 1 second.\n");
    text.push_str("# - Restart required after changing hotkey or index_db_path.\n");
    text.push_str("# - Strings must be in quotes (example: hotkey = \"Ctrl+Space\").\n");
    text.push_str("# - Use double backslashes for Windows paths (C:\\\\Users\\\\Admin\\\\...).\n");
    text.push_str("# - true/false and numbers are not quoted.\n");
    text.push_str("# - This is the active config. Legacy config.json is kept only as backup.\n");
    text.push_str("#\n");
    text.push_str("# Quick setup:\n");
    text.push_str("# 1) Keep exactly ONE hotkey value.\n");
    text.push_str("# 2) Save file.\n");
    text.push_str("# 3) Restart only if you changed hotkey/index_db_path.\n");
    text.push_str("#\n");
    text.push_str("# Safer Windows-friendly hotkeys you can use:\n");
    for option in &cfg.hotkey_recommended {
        text.push_str("# hotkey = ");
        text.push_str(&json_string(option));
        text.push('\n');
    }
    text.push_str("# Avoid common OS-reserved shortcuts like Alt+Tab, Ctrl+Esc. \"Win\" alone is safe.\n");
    text.push_str("# Internal schema version used by migrations; do not edit.\n");
    text.push_str("version = ");
    text.push_str(&cfg.version.to_string());
    text.push_str("\n\n");
    text.push_str("hotkey = ");
    text.push_str(&json_string(&cfg.hotkey));
    text.push_str("\n\n");

    text.push_str("# Start Nex automatically when you sign in (true/false)\n");
    text.push_str("launch_at_startup = ");
    text.push_str(if cfg.launch_at_startup {
        "true"
    } else {
        "false"
    });
    text.push_str("\n\n");

    text.push_str("# Number of results shown per query (valid range: 5..100)\n");
    text.push_str("max_results = ");
    text.push_str(&cfg.max_results.to_string());
    text.push_str("\n\n");

    text.push_str("# Folders scanned for local files.\n");
    text.push_str("discovery_roots = ");
    text.push_str(&roots_section);
    text.push_str("\n\n");
    text.push_str("# Folders excluded from local-file discovery.\n");
    text.push_str("# Nex also skips common system/temp/dev-noise paths automatically\n");
    text.push_str(
        "# (for example: Windows, Program Files, AppData, node_modules, .git, __pycache__).\n",
    );
    text.push_str("# Built-in exclusions affect file/folder indexing only, not app discovery.\n");
    text.push_str("discovery_exclude_roots = ");
    text.push_str(&excluded_roots_section);
    text.push_str("\n\n");
    text.push_str("# Where files/folders are created when the user types a name with no local match.\n");
    text.push_str("# Empty = Desktop of the current user.\n");
    text.push_str("default_create_dir = ");
    text.push_str(&json_string(&cfg.default_create_dir.to_string_lossy()));
    text.push_str("\n\n");
    text.push_str("# Create-file affordance: extensions offered when the typed name has no match.\n");
    text.push_str("create_file_extensions = ");
    text.push_str(&toml_string_array_section(&cfg.create_file_extensions));
    text.push_str("\ncreate_actions_enabled = ");
    text.push_str(if cfg.create_actions_enabled { "true" } else { "false" });
    text.push_str("\n\n");
    text.push_str("# Open bare domains (youtube.com) in the default browser from search.\n");
    text.push_str("open_url_in_default_browser = ");
    text.push_str(if cfg.open_url_in_default_browser { "true" } else { "false" });
    text.push_str("\nurl_tlds = ");
    text.push_str(&toml_string_array_section(&cfg.url_tlds));
    text.push_str("\n\n");

    text.push_str("# Toggle file and folder visibility in results.\n");
    text.push_str("show_files = ");
    text.push_str(if cfg.show_files { "true" } else { "false" });
    text.push('\n');
    text.push_str("show_folders = ");
    text.push_str(if cfg.show_folders { "true" } else { "false" });
    text.push_str("\n\n");

    text.push_str("# Search mode default: all | apps | files | folders | actions | clipboard\n");
    text.push_str("search_mode_default = ");
    text.push_str(&json_string(match cfg.search_mode_default {
        SearchMode::All => "all",
        SearchMode::Apps => "apps",
        SearchMode::Files => "files",
        SearchMode::Folders => "folders",
        SearchMode::Actions => "actions",
        SearchMode::Clipboard => "clipboard",
    }));
    text.push('\n');
    text.push_str(
        "# Enable query operators like kind:, modified:, created:, AND/OR/NOT and -term\n",
    );
    text.push_str("search_dsl_enabled = ");
    text.push_str(if cfg.search_dsl_enabled {
        "true"
    } else {
        "false"
    });
    text.push('\n');
    text.push_str("# Enable command mode uninstall actions (e.g. > uninstall appname)\n");
    text.push_str("uninstall_actions_enabled = ");
    text.push_str(if cfg.uninstall_actions_enabled {
        "true"
    } else {
        "false"
    });
    text.push_str("\n\n");

    text.push_str("# Web search in command mode (press > then type your query)\n");
    text.push_str("# Default is google for most users.\n");
    text.push_str(
        "# Options: google | duckduckgo | bing | brave | startpage | ecosia | yahoo | custom\n",
    );
    text.push_str("web_search_provider = ");
    text.push_str(&json_string(match cfg.web_search_provider {
        WebSearchProvider::Duckduckgo => "duckduckgo",
        WebSearchProvider::Google => "google",
        WebSearchProvider::Bing => "bing",
        WebSearchProvider::Brave => "brave",
        WebSearchProvider::Startpage => "startpage",
        WebSearchProvider::Ecosia => "ecosia",
        WebSearchProvider::Yahoo => "yahoo",
        WebSearchProvider::Custom => "custom",
    }));
    text.push('\n');
    text.push_str("# Used only when provider is custom. Must include {query}.\n");
    text.push_str("# Example: \"https://example.com/search?q={query}\"\n");
    text.push_str("web_search_custom_template = ");
    text.push_str(&json_string(&cfg.web_search_custom_template));
    text.push_str("\n\n");

    text.push_str("# Clipboard history provider settings\n");
    text.push_str("clipboard_enabled = ");
    text.push_str(if cfg.clipboard_enabled {
        "true"
    } else {
        "false"
    });
    text.push('\n');
    text.push_str("# Retention in minutes (valid range: 5..43200)\n");
    text.push_str("clipboard_retention_minutes = ");
    text.push_str(&cfg.clipboard_retention_minutes.to_string());
    text.push('\n');
    text.push_str("# Substring patterns skipped when capturing clipboard entries\n");
    text.push_str("clipboard_exclude_sensitive_patterns = ");
    text.push_str(&clipboard_patterns_section);
    text.push_str("\n\n");

    text.push_str("# File/folder discovery backend for filesystem enumeration.\n");
    text.push_str("# Options: \"auto\" (default) | \"walkdir\"\n");
    text.push_str("# - auto: native discovery; MFT for NTFS roots when the item cap allows,\n");
    text.push_str("#   walkdir otherwise.\n");
    text.push_str("# - walkdir: always use the built-in walkdir + ReadDirectoryChangesW pipeline.\n");
    text.push_str("file_discovery_backend = ");
    text.push_str(&json_string(cfg.file_discovery_backend.as_str()));
    text.push_str("\n\n");

    text.push_str("# Plugin SDK settings\n");
    text.push_str("plugins_enabled = ");
    text.push_str(if cfg.plugins_enabled { "true" } else { "false" });
    text.push('\n');
    text.push_str("# Keep safe mode true to prevent plugin command execution.\n");
    text.push_str("plugins_safe_mode = ");
    text.push_str(if cfg.plugins_safe_mode {
        "true"
    } else {
        "false"
    });
    text.push('\n');
    text.push_str(
        "# Game Mode: suppress the launcher hotkey while a likely game/fullscreen app is active.\n",
    );
    text.push_str("game_mode_enabled = ");
    text.push_str(if cfg.game_mode_enabled {
        "true"
    } else {
        "false"
    });
    text.push('\n');
    text.push_str(
        "# Grid View: display search results in a grid instead of a vertical list.\n",
    );
    text.push_str("grid_view = ");
    text.push_str(if cfg.grid_view { "true" } else { "false" });
    text.push('\n');
    text.push_str("# Panel background: glass (live refraction) | acrylic (frosted blur) | black (opaque) | white (opaque)\n");
    text.push_str("panel_background = ");
    text.push_str(&json_string(cfg.panel_background.as_str()));
    text.push('\n');
    text.push_str(
        "# View: expanded (idle app feed) | compact (bare search bar until you type)\n",
    );
    text.push_str("view_mode = ");
    text.push_str(&json_string(cfg.view_mode.as_str()));
    text.push('\n');
    text.push_str("plugin_paths = ");
    text.push_str(&plugin_paths_section);
    text.push_str("\n\n");

    text.push_str("# Quick Launch: the idle app list. Compact view mode hides it.\n");
    text.push_str("[voice]\n");
    text.push_str("# Off until a key is set and this is turned on. The key is read from\n");
    text.push_str("# NEX_VOICE_API_KEY first, then from api_key below.\n");
    text.push_str("enabled = ");
    text.push_str(if cfg.voice.enabled { "true" } else { "false" });
    text.push_str("\nmodel = ");
    text.push_str(&json_string(&cfg.voice.model));
    text.push_str("\nvoice = ");
    text.push_str(&json_string(&cfg.voice.voice));
    text.push_str("\napi_key = ");
    text.push_str(&json_string(&cfg.voice.api_key));
    text.push_str("\n# Empty means the system default device.\ninput_device = ");
    text.push_str(&json_string(&cfg.voice.input_device));
    text.push_str("\noutput_device = ");
    text.push_str(&json_string(&cfg.voice.output_device));
    text.push_str("
# Open the microphone each time the panel appears.
");
    text.push_str("listen_on_show = ");
    text.push_str(if cfg.voice.listen_on_show { "true" } else { "false" });
    text.push_str("\n# Close an idle session so an unused Nex does not hold a stream open.\n");
    text.push_str("idle_close_secs = ");
    text.push_str(&cfg.voice.idle_close_secs.to_string());
    text.push_str("\n\n");
    text.push_str("[quick_launch]\n");
    text.push_str("# Auto-fill Quick Launch up to this many items (valid range: 3..12); all pinned items are shown\n");
    text.push_str("max_items = ");
    text.push_str(&cfg.quick_launch.max_items.to_string());
    text.push('\n');
    text.push_str("# Apps pinned to Quick Launch (appear first, in this order).\n");
    text.push_str("# Store app paths or titles — paths are more stable across renames.\n");
    let pinned_section = toml_string_array_section(&cfg.quick_launch.pinned);
    text.push_str("pinned = ");
    text.push_str(&pinned_section);
    text.push('\n');
    text.push_str("# Auto-fill remaining slots from usage data\n");
    text.push_str("auto_fill = ");
    text.push_str(if cfg.quick_launch.auto_fill { "true" } else { "false" });
    text.push_str("\n\n");
    text.push_str("# Web bookmarks\nweb_bookmarks = [\n");
    for bookmark in &cfg.web_bookmarks {
        text.push_str("  { title = ");
        text.push_str(&json_string(&bookmark.title));
        text.push_str(", url = ");
        text.push_str(&json_string(&bookmark.url));
        text.push_str(", icon_path = ");
        text.push_str(&json_string(&bookmark.icon_path));
        text.push_str(" },\n");
    }
    text.push_str("]\n\n");

    text.push_str("# Runtime performance targets\n");
    text.push_str("# cache trim after hide in milliseconds (valid range: 100..10000)\n");
    text.push_str("idle_cache_trim_ms = ");
    text.push_str(&cfg.idle_cache_trim_ms.to_string());
    text.push('\n');
    text.push_str("# memory target in MB; sizes the overlay icon cache (valid range: 20..512)\n");
    text.push_str("active_memory_target_mb = ");
    text.push_str(&cfg.active_memory_target_mb.to_string());
    text.push('\n');
    text.push_str("# how long (ms) after hide before the icon cache is cleared; WebView stays warm (valid range: 500..600000)\n");
    text.push_str("ui_warm_release_ms = ");
    text.push_str(&cfg.ui_warm_release_ms.to_string());
    text.push('\n');
    text.push_str("# max Tantivy candidates fetched per file/folder query (valid range: 250..200000)\n");
    text.push_str("index_max_items_per_query_seed = ");
    text.push_str(&cfg.index_max_items_per_query_seed.to_string());
    text.push('\n');
    text.push_str("# Maximum folder depth indexed below each discovery root (0 = unlimited, max 256)\n");
    text.push_str("discovery_max_depth = ");
    text.push_str(&cfg.discovery_max_depth.to_string());
    text.push('\n');

    std::fs::write(path, text)?;
    Ok(())
}

/// True when a config change alters what discovery or the watchers read, so
/// providers must be rebuilt and the index refreshed. Query-time limits such
/// as `index_max_items_per_query_seed` are deliberately excluded.
pub fn discovery_settings_changed(previous: &Config, next: &Config) -> bool {
    previous.discovery_roots != next.discovery_roots
        || previous.discovery_exclude_roots != next.discovery_exclude_roots
        || previous.show_files != next.show_files
        || previous.show_folders != next.show_folders
        || previous.discovery_max_depth != next.discovery_max_depth
        || previous.file_discovery_backend != next.file_discovery_backend
}

pub fn validate(cfg: &Config) -> Result<(), String> {
    if cfg.max_results < 5 || cfg.max_results > 100 {
        return Err(format!(
            "max_results must be between 5 and 100, got {}",
            cfg.max_results
        ));
    }

    if cfg.index_db_path.as_os_str().is_empty() {
        return Err("index_db_path is required".into());
    }

    if cfg.config_path.as_os_str().is_empty() {
        return Err("config_path is required".into());
    }

    if cfg.hotkey.trim().is_empty() {
        return Err("hotkey is required".into());
    }

    if cfg.clipboard_retention_minutes < 5 || cfg.clipboard_retention_minutes > 43_200 {
        return Err(format!(
            "clipboard_retention_minutes must be between 5 and 43200, got {}",
            cfg.clipboard_retention_minutes
        ));
    }

    if cfg.idle_cache_trim_ms < 100 || cfg.idle_cache_trim_ms > 10_000 {
        return Err(format!(
            "idle_cache_trim_ms must be between 100 and 10000, got {}",
            cfg.idle_cache_trim_ms
        ));
    }

    if cfg.active_memory_target_mb < 20 || cfg.active_memory_target_mb > 512 {
        return Err(format!(
            "active_memory_target_mb must be between 20 and 512, got {}",
            cfg.active_memory_target_mb
        ));
    }

    if cfg.ui_warm_release_ms < 500 || cfg.ui_warm_release_ms > 600_000 {
        return Err(format!(
            "ui_warm_release_ms must be between 500 and 600000, got {}",
            cfg.ui_warm_release_ms
        ));
    }

    if cfg.discovery_max_depth > 256 {
        return Err(format!(
            "discovery_max_depth must be between 0 and 256, got {}",
            cfg.discovery_max_depth
        ));
    }
    if cfg.index_max_items_per_query_seed < 250 || cfg.index_max_items_per_query_seed > 200_000 {
        return Err(format!(
            "index_max_items_per_query_seed must be between 250 and 200000, got {}",
            cfg.index_max_items_per_query_seed
        ));
    }

    if cfg.web_search_provider == WebSearchProvider::Custom {
        let template = cfg.web_search_custom_template.trim();
        if template.is_empty() {
            return Err(
                "web_search_custom_template is required when web_search_provider=custom".into(),
            );
        }
        if !template.contains("{query}") {
            return Err("web_search_custom_template must include {query} placeholder".into());
        }
    }

    if cfg
        .discovery_roots
        .iter()
        .any(|root| root.as_os_str().is_empty())
    {
        return Err("discovery_roots contains an empty path".into());
    }

    if cfg
        .discovery_exclude_roots
        .iter()
        .any(|root| root.as_os_str().is_empty())
    {
        return Err("discovery_exclude_roots contains an empty path".into());
    }

    if !cfg.default_create_dir.as_os_str().is_empty()
        && (!cfg.default_create_dir.exists() || !cfg.default_create_dir.is_dir())
    {
        return Err("default_create_dir must be an existing directory when set".into());
    }

    for ext in &cfg.create_file_extensions {
        let trimmed = ext.trim();
        if trimmed.is_empty() || trimmed != ext || trimmed.contains('.') || trimmed.contains('/') || trimmed.contains('\\') {
            return Err(format!(
                "create_file_extensions entries must be bare extensions (no dot/slash/space), got {ext:?}"
            ).into());
        }
    }

    for tld in &cfg.url_tlds {
        let trimmed = tld.trim();
        if trimmed.is_empty() || trimmed != tld || trimmed.contains('.') || trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains(' ') {
            return Err(format!(
                "url_tlds entries must be bare TLDs (no dot/slash/space), got {tld:?}"
            ).into());
        }
    }

    if cfg
        .plugin_paths
        .iter()
        .any(|path| path.as_os_str().is_empty())
    {
        return Err("plugin_paths contains an empty path".into());
    }

    if cfg
        .clipboard_exclude_sensitive_patterns
        .iter()
        .any(|pattern| pattern.trim().is_empty())
    {
        return Err("clipboard_exclude_sensitive_patterns contains an empty pattern".into());
    }

    if cfg.quick_launch.max_items < 3 || cfg.quick_launch.max_items > 12 {
        return Err(format!(
            "quick_launch_max_items must be between 3 and 12, got {}",
            cfg.quick_launch.max_items
        ));
    }

    if cfg.quick_launch.pinned.iter().any(|p| p.trim().is_empty()) {
        return Err("quick_launch_pinned contains an empty entry".into());
    }

    for bookmark in &cfg.web_bookmarks {
        if bookmark.title.trim().is_empty() {
            return Err("web bookmark title is required".into());
        }
        normalize_bookmark_url(&bookmark.url)?;
    }

    crate::settings::validate_hotkey(&cfg.hotkey)
        .map_err(|error| format!("Invalid hotkey '{hotkey}': {error}", hotkey = cfg.hotkey))?;

    if cfg.version == 0 {
        return Err("version must be >= 1".into());
    }

    Ok(())
}

fn write_atomic(path: &Path, encoded: &str) -> Result<(), ConfigError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_path = parent.join(format!(".nex-config-{ts}.tmp"));
    let backup_path = parent.join(".nex-config.backup");

    std::fs::write(&temp_path, encoded)?;

    if backup_path.exists() {
        let _ = std::fs::remove_file(&backup_path);
    }
    if path.exists() {
        std::fs::rename(path, &backup_path)?;
    }

    match std::fs::rename(&temp_path, path) {
        Ok(()) => {
            if backup_path.exists() {
                let _ = std::fs::remove_file(&backup_path);
            }
            Ok(())
        }
        Err(error) => {
            if backup_path.exists() {
                let _ = std::fs::rename(&backup_path, path);
            }
            let _ = std::fs::remove_file(&temp_path);
            Err(ConfigError::Io(error))
        }
    }
}

fn toml_path_array_section(paths: &[PathBuf]) -> String {
    let values = paths
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    toml_string_array_section(&values)
}

fn toml_string_array_section(values: &[String]) -> String {
    if values.is_empty() {
        return "[]".to_string();
    }

    let body = values
        .iter()
        .map(|value| format!("  {}", json_string(value)))
        .collect::<Vec<_>>()
        .join(",\n");
    format!("[\n{body},\n]")
}

fn default_discovery_roots() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(profile_root) = windows_user_profile_root() {
            return vec![profile_root];
        }
    }

    Vec::new()
}

fn default_discovery_exclude_roots() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(profile_root) = windows_user_profile_root() {
            return vec![
                profile_root.join("AppData").join("Local").join("Temp"),
                profile_root
                    .join("AppData")
                    .join("Local")
                    .join("Microsoft")
                    .join("Windows")
                    .join("INetCache"),
            ];
        }
    }

    Vec::new()
}

#[cfg(target_os = "windows")]
fn windows_user_profile_root() -> Option<PathBuf> {
    if let Ok(user_profile) = std::env::var("USERPROFILE") {
        let trimmed = user_profile.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }

    let home_drive = std::env::var("HOMEDRIVE").ok();
    let home_path = std::env::var("HOMEPATH").ok();
    if let (Some(drive), Some(path)) = (home_drive, home_path) {
        let combined = format!("{}{}", drive.trim(), path.trim());
        let trimmed = combined.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }

    None
}

fn default_for_path(path: &Path) -> Config {
    let mut cfg = Config::default();
    cfg.config_path = path.to_path_buf();
    if cfg.index_db_path == Config::default().index_db_path {
        cfg.index_db_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("index.sqlite3");
    }
    cfg
}

fn apply_migrations(cfg: &mut Config, raw: &str) -> bool {
    let mut changed = false;
    let source_version = cfg.version.max(1);

    if cfg.version < CURRENT_CONFIG_VERSION {
        cfg.version = CURRENT_CONFIG_VERSION;
        changed = true;
    }

    if source_version < 2 {
        let had_idle_key = raw_has_key(raw, "idle_cache_trim_ms");
        let had_active_mem_key = raw_has_key(raw, "active_memory_target_mb");
        if !had_idle_key || cfg.idle_cache_trim_ms == LEGACY_IDLE_CACHE_TRIM_MS_V1 {
            cfg.idle_cache_trim_ms = Config::default().idle_cache_trim_ms;
            changed = true;
        }
        if !had_active_mem_key || cfg.active_memory_target_mb == LEGACY_ACTIVE_MEMORY_TARGET_MB_V1 {
            cfg.active_memory_target_mb = Config::default().active_memory_target_mb;
            changed = true;
        }
    }

    if source_version < 3 {
        if !raw_has_key(raw, "web_search_provider") {
            cfg.web_search_provider = Config::default().web_search_provider;
            changed = true;
        }
        if !raw_has_key(raw, "web_search_custom_template") {
            cfg.web_search_custom_template = Config::default().web_search_custom_template;
            changed = true;
        }
    }

    if source_version < 5 {
        if !raw_has_key(raw, "show_files") {
            cfg.show_files = Config::default().show_files;
            changed = true;
        }
        if !raw_has_key(raw, "show_folders") {
            cfg.show_folders = Config::default().show_folders;
            changed = true;
        }
    }

    if source_version < 6 && !raw_has_key(raw, "uninstall_actions_enabled") {
        cfg.uninstall_actions_enabled = Config::default().uninstall_actions_enabled;
        changed = true;
    }

    if source_version < 7 {
        if !raw_has_key(raw, "index_max_items_per_query_seed") {
            cfg.index_max_items_per_query_seed = Config::default().index_max_items_per_query_seed;
            changed = true;
        }
    }

    if source_version < 10 && !raw_has_key(raw, "game_mode_enabled") {
        cfg.game_mode_enabled = Config::default().game_mode_enabled;
        changed = true;
    }

    if source_version < 15 && !raw_has_key(raw, "file_discovery_backend") {
        cfg.file_discovery_backend = Config::default().file_discovery_backend;
        changed = true;
    }

    if source_version < 16 && !raw_has_key(raw, "ui_warm_release_ms") {
        cfg.ui_warm_release_ms = Config::default().ui_warm_release_ms;
        changed = true;
    }

    if source_version < 17 {
        if !raw_has_key(raw, "quick_launch") {
            // Check for old flat format and migrate to nested format
            let mut quick_launch = Config::default().quick_launch;
            
            // Try to read old flat format keys
            if raw_has_key(raw, "quick_launch_max_items") {
                quick_launch.max_items = raw_extract_u8(raw, "quick_launch_max_items").unwrap_or(6);
            }
            if raw_has_key(raw, "quick_launch_pinned") {
                quick_launch.pinned = raw_extract_string_array(raw, "quick_launch_pinned");
            }
            if raw_has_key(raw, "quick_launch_auto_fill") {
                quick_launch.auto_fill = raw_extract_bool(raw, "quick_launch_auto_fill").unwrap_or(false);
            }
            
            cfg.quick_launch = quick_launch;
            changed = true;
        }
    }

    if source_version < 18 && !raw_has_key(raw, "grid_view") {
        cfg.grid_view = Config::default().grid_view;
        changed = true;
    }

    if source_version < 19 && !raw_has_key(raw, "default_create_dir") {
        cfg.default_create_dir = Config::default().default_create_dir;
        changed = true;
    }

    if source_version < 20 && !raw_has_key(raw, "create_file_extensions") {
        cfg.create_file_extensions = Config::default().create_file_extensions;
        changed = true;
    }
    if source_version < 20 && !raw_has_key(raw, "create_actions_enabled") {
        cfg.create_actions_enabled = Config::default().create_actions_enabled;
        changed = true;
    }

    if source_version < 21 && !raw_has_key(raw, "open_url_in_default_browser") {
        cfg.open_url_in_default_browser = Config::default().open_url_in_default_browser;
        changed = true;
    }
    if source_version < 21 && !raw_has_key(raw, "url_tlds") {
        cfg.url_tlds = Config::default().url_tlds;
        changed = true;
    }

    if source_version < 22 && !raw_has_key(raw, "panel_background") {
        cfg.panel_background = Config::default().panel_background;
        changed = true;
    }

    if source_version < 23 {
        // The idle panel is the expanded browse view: with nothing typed it
        // lists pinned apps plus the ones actually opened, so auto-fill is
        // the default now. The setting still turns it back off.
        cfg.quick_launch.auto_fill = true;
        changed = true;
    }

    if source_version < 24 && !raw_has_key(raw, "view_mode") {
        // Existing installs keep the expanded idle feed they already have;
        // compact is opt-in from Settings.
        cfg.view_mode = ViewMode::Expanded;
        changed = true;
    }

    if source_version < 25 {
        // Quick Launch lost its own on/off switch: the View setting owns the
        // idle feed now. Anyone who had turned it off gets compact, so the
        // upgrade does not suddenly fill their idle panel.
        let was_enabled = raw_section_bool(raw, "quick_launch", "enabled")
            .or_else(|| raw_extract_bool(raw, "quick_launch_enabled"));
        if was_enabled == Some(false) {
            cfg.view_mode = ViewMode::Compact;
        }
        changed = true;
    }

    if source_version < 26 && !raw_has_key(raw, "discovery_max_depth") {
        // Previously depth was a hardcoded 5; adopt the new default (unlimited).
        cfg.discovery_max_depth = Config::default().discovery_max_depth;
        changed = true;
    }

    if source_version < 28 {
        // The panel now opens as a bare search bar over a vertical list.
        // `expanded` and `true` were the old defaults, so a config holding
        // them is indistinguishable from one that never chose; both move once
        // here, and any later choice sticks.
        cfg.view_mode = ViewMode::Compact;
        cfg.grid_view = false;
        changed = true;
    }

    // The two index caps bounded nothing (discovery never applied them), so they
    // are gone. A file that still carries them is rewritten once here so the dead
    // keys stop being copied forward into every future config.
    if raw_has_key(raw, "index_max_items_total") || raw_has_key(raw, "index_max_items_per_root") {
        changed = true;
    }

    if TEMPLATE_REQUIRED_KEYS
        .iter()
        .any(|key| !raw_has_key(raw, key))
    {
        changed = true;
    }

    if raw.contains(LEGACY_APP_DISPLAY_NAME) || raw.contains(LEGACY_APP_DIR_NAME_UNIX) {
        changed = true;
    }

    changed
}

fn persist_migrated_config(
    cfg: &Config,
    path: &Path,
    original_raw: &str,
    source_version: u32,
    source_path: &Path,
) -> Result<(), ConfigError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup_ext = source_path
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| !ext.trim().is_empty())
        .unwrap_or("txt");
    let backup_path = parent.join(format!(
        "config.v{}-backup-{}.{}",
        source_version.max(1),
        stamp,
        backup_ext
    ));
    std::fs::write(&backup_path, original_raw)?;
    write_user_template(cfg, path)
}

fn raw_has_key(raw: &str, key: &str) -> bool {
    let quoted = format!("\"{key}\"");
    if raw.contains(&quoted) {
        return true;
    }
    let toml_key = format!("{key} =");
    if raw.contains(&toml_key) {
        return true;
    }
    let bare = format!("{key}:");
    if raw.contains(&bare) {
        return true;
    }
    // Check for TOML section headers like [quick_launch]
    let section = format!("[{key}]");
    if raw.contains(&section) {
        return true;
    }
    false
}

/// Extract a boolean value from a TOML key like `key = true`.
fn raw_extract_bool(raw: &str, key: &str) -> Option<bool> {
    let patterns = [format!("{key} = true"), format!("{key}=true")];
    for pattern in &patterns {
        if raw.contains(pattern.as_str()) {
            return Some(true);
        }
    }
    let patterns = [format!("{key} = false"), format!("{key}=false")];
    for pattern in &patterns {
        if raw.contains(pattern.as_str()) {
            return Some(false);
        }
    }
    None
}

/// Extract `key` from a TOML table. Needed for settings that were removed from
/// the struct: the migration has to read the old file directly.
fn raw_section_bool(raw: &str, section: &str, key: &str) -> Option<bool> {
    let header = format!("[{section}]");
    let mut in_section = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line.eq_ignore_ascii_case(&header);
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(rest) = line.strip_prefix(key) {
            if let Some(value) = rest.trim_start().strip_prefix('=') {
                return match value.trim() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                };
            }
        }
    }
    None
}

/// Extract a u8 value from a TOML key like `key = 6`.
fn raw_extract_u8(raw: &str, key: &str) -> Option<u8> {
    let patterns = [
        format!("{key} = "),
        format!("{key}="),
    ];
    for pattern in &patterns {
        if let Some(pos) = raw.find(pattern.as_str()) {
            let after = &raw[pos + pattern.len()..];
            let num_str: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(num) = num_str.parse::<u8>() {
                return Some(num);
            }
        }
    }
    None
}

/// Extract a string array from a TOML key like `key = ["a", "b"]`.
fn raw_extract_string_array(raw: &str, key: &str) -> Vec<String> {
    let patterns = [
        format!("{key} = "),
        format!("{key}="),
    ];
    for pattern in &patterns {
        if let Some(pos) = raw.find(pattern.as_str()) {
            let after = &raw[pos + pattern.len()..];
            // Find the array content between [ and ]
            if let Some(start) = after.find('[') {
                let arr_content = &after[start..];
                if let Some(end) = arr_content.find(']') {
                    if end > 1 {
                        let arr_str = &arr_content[1..end];
                        // Parse quoted strings
                        let mut result = Vec::new();
                        for item in arr_str.split(',') {
                            let trimmed = item.trim();
                            // Remove quotes
                            let cleaned = trimmed.trim_matches('"').trim_matches('\'').trim();
                            if !cleaned.is_empty() {
                                result.push(cleaned.to_string());
                            }
                        }
                        return result;
                    }
                    // Empty array []
                    return Vec::new();
                }
            }
        }
    }
    Vec::new()
}

/// Which parser accepted the raw config text.
///
/// TOML is the documented format; JSON and JSON5 are read only so an old
/// install keeps working. The caller uses this to migrate the file to TOML
/// instead of leaving it in a legacy format forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigFormat {
    Toml,
    Json,
    Json5,
}

impl ConfigFormat {
    /// True when the text was not TOML and should be rewritten as TOML.
    fn is_legacy(self) -> bool {
        !matches!(self, ConfigFormat::Toml)
    }

    fn name(self) -> &'static str {
        match self {
            ConfigFormat::Toml => "TOML",
            ConfigFormat::Json => "JSON",
            ConfigFormat::Json5 => "JSON5",
        }
    }
}

fn parse_text(raw: &str) -> Result<Config, ConfigError> {
    parse_text_with_format(raw).map(|(cfg, _)| cfg)
}

fn parse_text_with_format(raw: &str) -> Result<(Config, ConfigFormat), ConfigError> {
    let toml_err = match toml::from_str::<Config>(raw) {
        Ok(cfg) => return Ok((cfg, ConfigFormat::Toml)),
        Err(error) => error,
    };
    let json_err = match serde_json::from_str::<Config>(raw) {
        Ok(cfg) => return Ok((cfg, ConfigFormat::Json)),
        Err(error) => error,
    };
    // JSON5 last: it accepts things neither TOML nor JSON does (comments,
    // single quotes, unquoted keys), so a config that reaches here is being
    // read in a format the docs never describe. It is still accepted so an
    // existing install does not lose its settings, but the caller rewrites it
    // as TOML with a backup, which is the only way the user finds out.
    match json5::from_str::<Config>(raw) {
        Ok(cfg) => Ok((cfg, ConfigFormat::Json5)),
        Err(_json5_err) => {
            let looks_like_toml = raw.contains('[') || raw.contains(" = ");
            let looks_like_json = raw.trim_start().starts_with('{');

            let msg = if looks_like_toml {
                format!(
                    "Config error: {}. Check your config.toml syntax.",
                    toml_err
                )
            } else if looks_like_json {
                format!(
                    "Config error: {}. JSON config is still read but TOML is preferred. Use config.toml instead.",
                    json_err
                )
            } else {
                format!(
                    "Config error: {}. Check your config file format — TOML is expected (key = \"value\").",
                    toml_err
                )
            };
            Err(ConfigError::Parse(msg))
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_app_data_dir(app_dir_name: &str) -> Option<PathBuf> {
    if let Ok(app_data) = std::env::var("APPDATA") {
        return Some(PathBuf::from(app_data).join(app_dir_name));
    }

    if let Ok(user_profile) = std::env::var("USERPROFILE") {
        return Some(
            PathBuf::from(user_profile)
                .join("AppData")
                .join("Roaming")
                .join(app_dir_name),
        );
    }

    None
}

#[cfg(not(target_os = "windows"))]
fn unix_app_data_dir(app_dir_name: &str) -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(xdg).join(app_dir_name));
    }

    if let Ok(home) = std::env::var("HOME") {
        return Some(PathBuf::from(home).join(".config").join(app_dir_name));
    }

    None
}

fn migrate_legacy_app_data_dir(preferred: PathBuf, legacy: Option<PathBuf>) -> PathBuf {
    let Some(legacy) = legacy else {
        return preferred;
    };

    if legacy == preferred || !legacy.exists() {
        return preferred;
    }

    if !preferred.exists() {
        if let Some(parent) = preferred.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return match std::fs::rename(&legacy, &preferred) {
            Ok(()) => preferred,
            Err(_) => legacy,
        };
    }

    match move_missing_entries(&legacy, &preferred) {
        Ok(()) => preferred,
        Err(_) => {
            if app_data_dir_has_state(&preferred) || !app_data_dir_has_state(&legacy) {
                preferred
            } else {
                legacy
            }
        }
    }
}

fn move_missing_entries(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if target.exists() {
            continue;
        }
        std::fs::rename(entry.path(), target)?;
    }

    let is_empty = std::fs::read_dir(from)?.next().transpose()?.is_none();
    if is_empty {
        let _ = std::fs::remove_dir(from);
    }
    Ok(())
}

fn app_data_dir_has_state(path: &Path) -> bool {
    [CONFIG_FILE_NAME, LEGACY_CONFIG_FILE_NAME, "index.sqlite3"]
        .iter()
        .any(|file_name| path.join(file_name).exists())
}

fn rewrite_managed_paths_to_current_app_dir(cfg: &mut Config) -> bool {
    let current_dir = stable_app_data_dir();

    #[cfg(target_os = "windows")]
    let legacy_dir = windows_app_data_dir(LEGACY_APP_DIR_NAME_WINDOWS);
    #[cfg(not(target_os = "windows"))]
    let legacy_dir = unix_app_data_dir(LEGACY_APP_DIR_NAME_UNIX);

    let Some(legacy_dir) = legacy_dir else {
        return false;
    };
    if legacy_dir == current_dir {
        return false;
    }

    let mut changed = false;

    if let Some(rebased) = rebase_managed_path(&cfg.index_db_path, &legacy_dir, &current_dir) {
        cfg.index_db_path = rebased;
        changed = true;
    }

    for plugin_path in &mut cfg.plugin_paths {
        if let Some(rebased) = rebase_managed_path(plugin_path, &legacy_dir, &current_dir) {
            *plugin_path = rebased;
            changed = true;
        }
    }

    changed
}

fn rebase_managed_path(path: &Path, from_root: &Path, to_root: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(from_root).ok()?;
    Some(to_root.join(relative))
}

#[cfg(test)]
mod discovery_settings_changed_tests {
    use super::*;

    #[test]
    fn seed_limit_alone_is_not_a_discovery_change() {
        let previous = Config::default();
        let mut next = previous.clone();
        next.index_max_items_per_query_seed = previous.index_max_items_per_query_seed + 500;
        next.max_results = previous.max_results + 1;
        assert!(!discovery_settings_changed(&previous, &next));
    }

    #[test]
    fn discovery_inputs_are_discovery_changes() {
        let previous = Config::default();
        let mut next = previous.clone();
        next.show_files = !previous.show_files;
        assert!(discovery_settings_changed(&previous, &next));

        let mut next = previous.clone();
        next.discovery_exclude_roots.push(PathBuf::from("C:\\skip"));
        assert!(discovery_settings_changed(&previous, &next));

        let mut next = previous.clone();
        next.discovery_max_depth += 1;
        assert!(discovery_settings_changed(&previous, &next));
    }
}

#[cfg(test)]
mod unreadable_config_tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nex-config-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// A value written by a newer build than this one used to fail the whole file,
    /// which took the process down with it: the 3.4.0 binary met
    /// `panel_background = "acrylic"` and never showed a window.
    #[test]
    fn a_value_this_build_does_not_know_keeps_the_rest_of_the_file() {
        let raw = concat!(
            "version = 13\n",
            "panel_background = \"liquid_metal\"\n",
            "view_mode = \"carousel\"\n",
            "search_mode = \"telepathy\"\n",
            "web_search_provider = \"askjeeves\"\n",
            "max_results = 42\n",
        );
        let (config, _format) =
            parse_text_with_format(raw).expect("one unknown value must not fail the file");

        // Each unknown value falls back to its own default, and nothing else moves.
        assert_eq!(config.panel_background, PanelBackground::default());
        assert_eq!(config.view_mode, ViewMode::default());
        assert_eq!(config.search_mode_default, SearchMode::default());
        assert_eq!(config.web_search_provider, WebSearchProvider::default());
        assert_eq!(config.max_results, 42);
    }

    #[test]
    fn known_values_still_read_exactly() {
        let raw = "version = 13\npanel_background = \"Acrylic\"\nview_mode = \"expanded\"\n";
        let (config, _format) = parse_text_with_format(raw).expect("known values parse");
        assert_eq!(config.panel_background, PanelBackground::Acrylic);
        assert_eq!(config.view_mode, ViewMode::Expanded);
    }

    /// A file that cannot be parsed at all must not end the session: it is kept
    /// beside the original and Nex starts on defaults, where the settings UI can
    /// still be reached.
    #[test]
    fn an_unreadable_config_is_kept_aside_and_the_session_starts_on_defaults() {
        let dir = scratch_dir("recover");
        let path = dir.join(CONFIG_FILE_NAME);
        std::fs::write(&path, "panel_background = \"unterminated\n").expect("write broken config");

        let (config, notice) = load_for_startup(Some(&path));

        assert_eq!(config.panel_background, PanelBackground::Glass);
        assert!(notice.is_some(), "the reset has to be reported to the user");
        assert!(!path.exists(), "the unreadable file should move aside");
        assert!(
            dir.join("config.toml.invalid").exists(),
            "the original must be kept for repair"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_readable_config_is_loaded_as_written() {
        let dir = scratch_dir("readable");
        let path = dir.join(CONFIG_FILE_NAME);
        let mut expected = default_for_path(&path);
        expected.panel_background = PanelBackground::White;
        expected.max_results = 7;
        let encoded = toml::to_string_pretty(&expected).expect("encode");
        std::fs::write(&path, encoded).expect("write config");

        let (config, notice) = load_for_startup(Some(&path));

        assert_eq!(config.panel_background, PanelBackground::White);
        assert_eq!(config.max_results, 7);
        assert!(notice.is_none(), "a readable config says nothing");
        assert!(!dir.join("config.toml.invalid").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}


#[cfg(test)]
mod startup_backup_tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nex-cfg-backup-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// Every save keeps a timestamped backup. When the live file is unreadable
    /// the newest one is the last settings that worked, so it is used instead of
    /// resetting the user - the offer those backups never had.
    #[test]
    fn an_unreadable_config_is_replaced_by_the_newest_backup() {
        let dir = scratch("restore");
        let path = dir.join(CONFIG_FILE_NAME);

        let mut older = Config::default();
        older.panel_background = PanelBackground::Glass;
        std::fs::write(dir.join("config.backup-100.toml"), toml::to_string_pretty(&older).unwrap())
            .expect("write older");

        let mut newer = Config::default();
        newer.panel_background = PanelBackground::White;
        newer.max_results = 33;
        std::fs::write(dir.join("config.backup-200.toml"), toml::to_string_pretty(&newer).unwrap())
            .expect("write newer");

        std::fs::write(&path, "panel_background = \"unterminated
").expect("write broken");

        let (config, notice) = load_for_startup(Some(&path));

        assert_eq!(config.panel_background, PanelBackground::White);
        assert_eq!(config.max_results, 33);
        let notice = notice.expect("a restore has to be reported");
        assert!(notice.contains("Restored"), "unexpected notice: {notice}");
        // The broken file is kept for repair and the live file now parses.
        assert!(dir.join(CONFIG_INVALID_FILE_NAME).exists());
        assert!(load(Some(&path)).is_ok(), "the restored file must be readable");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_newest_backup_wins_regardless_of_name() {
        let dir = scratch("newest");
        let path = dir.join(CONFIG_FILE_NAME);
        std::fs::write(dir.join("config.backup-100.toml"), "version = 28
").unwrap();
        std::fs::write(dir.join("config.v27-backup-200.toml"), "version = 28
").unwrap();
        let newest = latest_backup(&path).expect("a backup");
        assert_eq!(newest.file_name().unwrap(), "config.v27-backup-200.toml");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod voice_config_tests {
    use super::*;

    #[test]
    fn voice_is_off_and_defaulted_when_the_section_is_absent() {
        let config = Config::default();
        assert!(!config.voice.enabled);
        assert_eq!(config.voice.model, "gemini-live-2.5-flash-native-audio");
        assert_eq!(config.voice.idle_close_secs, 120);
        // A key is never invented: an empty one means the env var is the only
        // source, and with neither, voice stays off.
        assert!(config.voice.api_key.is_empty());
    }

    #[test]
    fn listening_when_the_panel_opens_is_opt_in() {
        assert!(!Config::default().voice.listen_on_show);
        let raw = "[voice]
enabled = true
listen_on_show = true
";
        let config: Config = toml::from_str(raw).expect("the flag parses");
        assert!(config.voice.listen_on_show);
    }

    #[test]
    fn a_voice_section_is_read_from_toml() {
        let raw = r#"
            max_results = 12

            [voice]
            enabled = true
            model = "gemini-3.8-live"
            voice = "Kore"
            api_key = "test-key"
            input_device = "Yeti"
            output_device = "Speakers"
            idle_close_secs = 45
        "#;
        let config: Config = toml::from_str(raw).expect("a config with a voice section parses");
        assert!(config.voice.enabled);
        assert_eq!(config.voice.model, "gemini-3.8-live");
        assert_eq!(config.voice.voice, "Kore");
        assert_eq!(config.voice.api_key, "test-key");
        assert_eq!(config.voice.input_device, "Yeti");
        assert_eq!(config.voice.idle_close_secs, 45);
    }

    #[test]
    fn a_typo_in_the_voice_section_does_not_stop_the_app() {
        // The same failure the acrylic panel background caused once: an unknown
        // value must not end the process on startup.
        let raw = r#"
            [voice]
            enabled = true
            model = ""
            idle_close_secs = 0
        "#;
        let config: Config = toml::from_str(raw).expect("voice values are plain scalars");
        // The session refuses an empty model and an empty key rather than
        // starting something that cannot work.
        assert!(config.voice.model.is_empty());
    }
}

#[cfg(test)]
mod template_completeness_tests {
    use super::*;

    /// Every voice setting must survive a rewrite.
    ///
    /// This is not hypothetical: `listen_on_show` was missing from the template
    /// writer, so the first time Nex rewrote config.toml the setting vanished and
    /// voice silently stopped listening when the panel opened. A key that exists
    /// in the struct but not in the writer is a setting that deletes itself.
    #[test]
    fn every_voice_setting_is_written_into_the_template() {
        let mut config = Config::default();
        config.voice.enabled = true;
        config.voice.listen_on_show = true;
        config.voice.api_key = "probe-key".to_string();
        config.voice.input_device = "probe-in".to_string();
        config.voice.output_device = "probe-out".to_string();
        config.voice.idle_close_secs = 77;

        let dir = std::env::temp_dir().join(format!("nex-voice-template-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join("config.toml");
        write_user_template_toml(&config, &path).expect("the template is written");
        let text = std::fs::read_to_string(&path).expect("the template is readable");
        std::fs::remove_dir_all(&dir).ok();

        for key in [
            "enabled = true",
            "model = ",
            "voice = ",
            "api_key = \"probe-key\"",
            "input_device = \"probe-in\"",
            "output_device = \"probe-out\"",
            "listen_on_show = true",
            "idle_close_secs = 77",
        ] {
            assert!(
                text.contains(key),
                "the template drops a voice setting: {key} is missing from\n{text}"
            );
        }
    }

    /// And the file it writes must load back to the same values.
    #[test]
    fn a_written_template_round_trips_the_voice_section() {
        let mut config = Config::default();
        config.voice.enabled = true;
        config.voice.listen_on_show = true;
        config.voice.idle_close_secs = 45;

        let dir = std::env::temp_dir().join(format!("nex-voice-roundtrip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join("config.toml");
        write_user_template_toml(&config, &path).expect("written");
        let text = std::fs::read_to_string(&path).expect("readable");
        std::fs::remove_dir_all(&dir).ok();

        let reloaded: Config = toml::from_str(&text).expect("the template parses as config");
        assert!(reloaded.voice.enabled);
        assert!(reloaded.voice.listen_on_show, "the microphone setting survived the write");
        assert_eq!(reloaded.voice.idle_close_secs, 45);
    }
}
