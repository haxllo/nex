//! Typed projection of the editable Settings fields. Never send a full old
//! snapshot back: the AppBar, recovery shortcut or config watcher may have
//! changed unrelated preferences while the user was editing.
use crate::config::{Config, PanelBackground, SearchMode, ViewMode, WebSearchProvider};
use crate::settings_snapshot::Feedback;
use super::extras::Extra;

#[derive(Debug, Copy, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Values {
    pub bar_enabled: bool,
    pub dock_enabled: bool,
    pub dock_auto_hide: bool,
    dock_glass_display_capture: bool,
    launcher_glass_display_capture: bool,
    appbar_glass_window_capture: bool,
    appbar_glass_display_capture: bool,
    launch_at_startup: bool,
    pub panel_background: PanelBackground,
    view_mode: ViewMode,
    grid_view: bool,
    quick_launch_auto_fill: bool,
    quick_launch_max_items: u8,
    max_results: u16,
    show_files: bool,
    show_folders: bool,
    search_mode_default: SearchMode,
    search_dsl_enabled: bool,
    web_search_provider: WebSearchProvider,
    #[serde(skip)]
    custom_available: bool,
}

impl Values {
    pub fn from_config(cfg: &Config, dock_enabled: bool) -> Self {
        Self {
            bar_enabled: cfg.bar_enabled,
            dock_enabled,
            dock_auto_hide: cfg.dock_auto_hide,
            dock_glass_display_capture: cfg.dock_glass_display_capture,
            launcher_glass_display_capture: cfg.launcher_glass_display_capture,
            appbar_glass_window_capture: cfg.appbar_glass_window_capture,
            appbar_glass_display_capture: cfg.appbar_glass_display_capture,
            launch_at_startup: cfg.launch_at_startup,
            panel_background: cfg.panel_background,
            view_mode: cfg.view_mode,
            grid_view: cfg.grid_view,
            quick_launch_auto_fill: cfg.quick_launch.auto_fill,
            quick_launch_max_items: cfg.quick_launch.max_items,
            max_results: cfg.max_results,
            show_files: cfg.show_files,
            show_folders: cfg.show_folders,
            search_mode_default: cfg.search_mode_default,
            search_dsl_enabled: cfg.search_dsl_enabled,
            web_search_provider: cfg.web_search_provider,
            custom_available: cfg.web_search_custom_template.contains("{query}"),
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Page {
    Desktop,
    Appearance,
    Launcher,
    Search,
    Folders,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Field {
    Bar, Dock, AutoHide, DockGlass, LauncherGlass, AppBarGlass, AppBarDisplay, Startup, Material, Layout, Grid, Fill, Pins,
    Mode, Files, Folders, Results, Dsl, Provider,
}

/// Choices address a specific draft value; a click is never a relative cycle
/// through intermediate themes, and does not persist a partial edit.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    Material(PanelBackground),
    Layout(ViewMode),
}

impl Choice {
    pub const MATERIALS: [Self; 4] = [
        Self::Material(PanelBackground::Black),
        Self::Material(PanelBackground::White),
        Self::Material(PanelBackground::Acrylic),
        Self::Material(PanelBackground::Glass),
    ];
    pub const LAYOUTS: [Self; 2] = [
        Self::Layout(ViewMode::Compact),
        Self::Layout(ViewMode::Expanded),
    ];

    pub fn field(self) -> Field {
        match self {
            Self::Material(_) => Field::Material,
            Self::Layout(_) => Field::Layout,
        }
    }

    pub fn current(field: Field, values: Values) -> Option<Self> {
        match field {
            Field::Material => Some(Self::Material(values.panel_background)),
            Field::Layout => Some(Self::Layout(values.view_mode)),
            _ => None,
        }
    }

    pub fn adjacent(mut self, forward: bool) -> Self {
        let options: &[Self] = match self {
            Self::Material(_) => &Self::MATERIALS,
            Self::Layout(_) => &Self::LAYOUTS,
        };
        cycle(&mut self, options, forward);
        self
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Material(PanelBackground::Black) => "Black",
            Self::Material(PanelBackground::White) => "White",
            Self::Material(PanelBackground::Acrylic) => "Acrylic",
            Self::Material(PanelBackground::Glass) => "Liquid Glass",
            Self::Layout(ViewMode::Compact) => "Compact",
            Self::Layout(ViewMode::Expanded) => "Expanded",
        }
    }
}

impl Page {
    pub const ALL: [Self; 5] = [Self::Desktop, Self::Appearance, Self::Launcher, Self::Search, Self::Folders];

    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Appearance => "Appearance",
            Self::Launcher => "Launcher",
            Self::Search => "Search",
            Self::Folders => "Folders",
        }
    }

    pub fn fields(self) -> &'static [Field] {
        use Field::*;
        match self {
            Self::Desktop => &[Bar, Dock, AutoHide, Startup],
            Self::Appearance => &[Material, LauncherGlass, DockGlass, AppBarGlass, AppBarDisplay],
            Self::Launcher => &[Layout, Grid, Fill, Pins],
            Self::Search => &[Mode, Files, Folders, Results, Dsl, Provider],
            Self::Folders => &[],
        }
    }
}

impl Field {
    pub fn title(self) -> &'static str {
        match self {
            Self::Bar => "AppBar",
            Self::Dock => "Dock",
            Self::AutoHide => "Auto-hide Dock",
            Self::DockGlass => "Allow display capture for Dock Glass",
            Self::LauncherGlass => "Allow display capture for Launcher Glass",
            Self::AppBarGlass => "Allow window capture for AppBar Glass",
            Self::AppBarDisplay => "Allow display capture for AppBar Glass",
            Self::Startup => "Launch Nex at sign-in",
            Self::Material => "Shell material",
            Self::Layout => "Launcher on open",
            Self::Grid => "Show apps in a grid",
            Self::Fill => "Include recent apps",
            Self::Pins => "Number of shortcuts",
            Self::Mode => "Start search in",
            Self::Files => "Include files",
            Self::Folders => "Include folders",
            Self::Results => "Maximum results",
            Self::Dsl => "Search operators",
            Self::Provider => "Web search provider",
        }
    }

    pub fn is_toggle(self) -> bool {
        !matches!(self, Self::Material | Self::Layout | Self::Pins | Self::Mode | Self::Results | Self::Provider)
    }

    pub fn value(self, v: Values) -> String {
        let on = match self {
            Self::Bar => v.bar_enabled,
            Self::Dock => v.dock_enabled,
            Self::AutoHide => v.dock_auto_hide,
            Self::DockGlass => v.dock_glass_display_capture,
            Self::LauncherGlass => v.launcher_glass_display_capture,
            Self::AppBarGlass => v.appbar_glass_window_capture,
            Self::AppBarDisplay => v.appbar_glass_display_capture,
            Self::Startup => v.launch_at_startup,
            Self::Grid => v.grid_view,
            Self::Fill => v.quick_launch_auto_fill,
            Self::Files => v.show_files,
            Self::Folders => v.show_folders,
            Self::Dsl => v.search_dsl_enabled,
            Self::Provider => return v.web_search_provider.label().into(),
            Self::Pins => return v.quick_launch_max_items.to_string(),
            Self::Results => return v.max_results.to_string(),
            Self::Material => return Choice::Material(v.panel_background).label().into(),
            Self::Layout => return Choice::Layout(v.view_mode).label().into(),
            Self::Mode => return format!("{:?}", v.search_mode_default),
        };
        (if on { "On" } else { "Off" }).into()
    }
}

fn cycle<T: Copy + Eq>(value: &mut T, options: &[T], forward: bool) {
    let Some(i) = options.iter().position(|x| *x == *value) else { return };
    *value = options[(i + if forward { 1 } else { options.len() - 1 }) % options.len()];
}

pub(super) struct Draft {
    pub extra: Extra,
    baseline: Extra,
    next_id: usize,
    pub saved: Values,
    pub edit: Values,
    pub status: &'static str,
    pub saving: bool,
    pub error: Option<String>,
    pub applied: bool,
    pub needs_persist: bool,
}

impl Draft {
    pub fn new(saved: Values, status: &'static str) -> Self {
        Self {
            extra: Extra::default(),
            baseline: Extra::default(),
            next_id: 0,
            saved,
            edit: saved,
            status,
            saving: false,
            error: None,
            applied: false,
            needs_persist: false,
        }
    }

    pub fn from_config(cfg: &Config, dock_enabled: bool, status: &'static str) -> Self {
        let mut draft = Self::new(Values::from_config(cfg, dock_enabled), status);
        draft.extra = Extra::from_config(cfg);
        draft.baseline = draft.extra.clone();
        draft.next_id = draft.extra.folders.len();
        draft
    }

    pub fn changed(&self) -> bool {
        self.edit != self.saved || self.extra.different(&self.baseline)
    }

    pub fn dirty(&self) -> bool {
        self.changed() || self.needs_persist
    }

    /// Indicators are a projection of the same draft, including recovery
    /// and externally acknowledged saves. No second dirty flag to reset.
    pub fn page_changed(&self, page: Page) -> bool {
        let (a, b) = (self.edit, self.saved);
        match page {
            Page::Desktop => self.needs_persist || self.extra.shortcut != self.baseline.shortcut
                || a.bar_enabled != b.bar_enabled || a.dock_enabled != b.dock_enabled
                || a.dock_auto_hide != b.dock_auto_hide || a.launch_at_startup != b.launch_at_startup,
            Page::Appearance => a.panel_background != b.panel_background
                || a.dock_glass_display_capture != b.dock_glass_display_capture
                || a.launcher_glass_display_capture != b.launcher_glass_display_capture
                || a.appbar_glass_window_capture != b.appbar_glass_window_capture
                || a.appbar_glass_display_capture != b.appbar_glass_display_capture,
            Page::Launcher => a.view_mode != b.view_mode || a.grid_view != b.grid_view
                || a.quick_launch_max_items != b.quick_launch_max_items
                || a.quick_launch_auto_fill != b.quick_launch_auto_fill,
            Page::Search => a.max_results != b.max_results || a.show_files != b.show_files
                || a.show_folders != b.show_folders || a.search_mode_default != b.search_mode_default
                || a.search_dsl_enabled != b.search_dsl_enabled || a.web_search_provider != b.web_search_provider,
            Page::Folders => self.roots_changed(),
        }
    }

    pub fn roots_changed(&self) -> bool {
        self.extra.folders_changed(&self.baseline)
    }

    pub fn add_folder(&mut self, path: &str) {
        if self.saving { return; }
        self.applied = false;
        self.error = self.extra.add(path, self.next_id).err();
        if self.error.is_none() { self.next_id += 1; }
    }

    pub fn remove_folder(&mut self, id: usize) {
        if !self.saving && self.extra.remove(id) {
            self.applied = false;
            self.error = None;
        }
    }

    pub fn set_shortcut(&mut self, combo: &str) {
        if self.saving || combo.is_empty() { return; }
        self.applied = false;
        match crate::settings::validate_hotkey(combo) {
            Ok(combo) => {
                self.extra.shortcut = combo;
                self.error = None;
            }
            Err(message) => self.error = Some(message),
        }
    }

    pub fn enabled(&self, field: Field, forward: bool) -> bool {
        if self.saving { return false; }
        match field {
            Field::Dock => self.status != "comparison",
            Field::AutoHide => self.edit.dock_enabled || self.status == "comparison",
            Field::Pins => if forward { self.edit.quick_launch_max_items < 12 }
                            else { self.edit.quick_launch_max_items > 3 },
            Field::Results => if forward { self.edit.max_results < 100 }
                               else { self.edit.max_results > 5 },
            _ => true,
        }
    }

    pub fn select(&mut self, choice: Choice) {
        if !self.enabled(choice.field(), true) { return; }
        match choice {
            Choice::Material(value) => self.edit.panel_background = value,
            Choice::Layout(value) => self.edit.view_mode = value,
        }
        self.applied = false;
        self.error = None;
    }

    pub fn change(&mut self, field: Field, forward: bool) {
        if !self.enabled(field, forward) { return; }
        use SearchMode as S;
        use WebSearchProvider as W;
        let v = &mut self.edit;
        match field {
            Field::Bar => v.bar_enabled = !v.bar_enabled,
            Field::Dock => v.dock_enabled = !v.dock_enabled,
            Field::AutoHide => v.dock_auto_hide = !v.dock_auto_hide,
            Field::DockGlass => v.dock_glass_display_capture = !v.dock_glass_display_capture,
            Field::LauncherGlass => v.launcher_glass_display_capture = !v.launcher_glass_display_capture,
            Field::AppBarGlass => v.appbar_glass_window_capture = !v.appbar_glass_window_capture,
            Field::AppBarDisplay => v.appbar_glass_display_capture = !v.appbar_glass_display_capture,
            Field::Startup => v.launch_at_startup = !v.launch_at_startup,
            Field::Grid => v.grid_view = !v.grid_view,
            Field::Fill => v.quick_launch_auto_fill = !v.quick_launch_auto_fill,
            Field::Files => v.show_files = !v.show_files,
            Field::Folders => v.show_folders = !v.show_folders,
            Field::Dsl => v.search_dsl_enabled = !v.search_dsl_enabled,
            Field::Material | Field::Layout => {
                if let Some(choice) = Choice::current(field, *v) {
                    self.select(choice.adjacent(forward));
                }
                return;
            }
            Field::Mode => cycle(&mut v.search_mode_default,
                &[S::All, S::Apps, S::Files, S::Folders, S::Actions, S::Clipboard], forward),
            Field::Provider => {
                let options = [
                    W::Google, W::Duckduckgo, W::Bing, W::Brave, W::Startpage, W::Ecosia, W::Yahoo, W::Custom,
                ];
                // Custom is usable only if a template was configured outside Settings.
                let n = if v.custom_available { options.len() } else { options.len() - 1 };
                cycle(&mut v.web_search_provider, &options[..n], forward);
            }
            Field::Pins => v.quick_launch_max_items = if forward { v.quick_launch_max_items + 1 }
                else { v.quick_launch_max_items - 1 },
            Field::Results => v.max_results = if forward { v.max_results + 1 } else { v.max_results - 1 },
        }
        self.applied = false;
        self.error = None;
    }

    pub fn revert(&mut self) {
        if !self.saving {
            self.edit = self.saved;
            self.extra = self.baseline.clone();
            self.error = None;
            self.applied = false;
        }
    }

    pub fn begin_save(&mut self) -> Option<String> {
        if !self.dirty() || self.saving { return None; }
        let mut cfg = serde_json::json!(self.edit);
        let saved = serde_json::json!(self.saved);
        let fields = cfg.as_object_mut()?;
        fields.retain(|key, value| saved.get(key.as_str()) != Some(&*value));
        self.extra.patch(&self.baseline, fields);
        if self.status == "comparison" {
            fields.remove("dockEnabled");
        } else if self.needs_persist {
            fields.insert("dockEnabled".into(), self.edit.dock_enabled.into());
        }
        self.saving = true;
        self.error = None;
        Some(serde_json::json!({"t":"save","cfg":cfg}).to_string())
    }

    pub fn receive(&mut self, update: Feedback) {
        match update {
            Feedback::DockStatus(status) => {
                self.status = status;
                if status == "comparison" { self.edit.dock_enabled = self.saved.dock_enabled; }
            }
            Feedback::DockRestored(persisted) => {
                // Ctrl+Alt+Shift+F11 wins over a pending edit. Keep unrelated edits.
                self.saved.dock_enabled = false;
                self.edit.dock_enabled = false;
                self.status = "off";
                self.needs_persist = !persisted;
                self.applied = false;
            }
            Feedback::Saved(result) if self.saving => {
                self.saving = false;
                match result {
                    Ok(()) => {
                        self.saved = self.edit;
                        self.baseline = self.extra.clone();
                        self.needs_persist = false;
                        self.applied = true;
                    }
                    Err(message) => self.error = Some(message),
                }
            }
            _ => {}
        }
    }

    pub fn dock_hint(&self) -> &'static str {
        if self.status == "comparison" { return "Comparison mode keeps the Windows taskbar."; }
        if self.edit.dock_enabled != self.saved.dock_enabled {
            return if self.edit.dock_enabled { "Save to replace the Windows taskbar on one display." }
                else { "Save to turn off Dock and restore the taskbar." };
        }
        match self.status {
            "leased" => "Windows taskbar hidden. Restore with Ctrl+Alt+Shift+F11.",
            "pending" => "Dock ready. Windows has not hidden the taskbar.",
            "monitors" => "Dock paused. Replacement requires one display.",
            "conflict" => "Restore shortcut unavailable. Taskbar stays visible.",
            "recoveryLost" | "unavailable" => "Dock unavailable. Windows keeps the taskbar.",
            "checking" => "Checking the independent restore shortcut…",
            "waiting" | "waitingNative" => "Waiting for Dock. Windows keeps the taskbar.",
            _ => "Replace the Windows taskbar while Nex runs on one display.",
        }
    }
}

#[cfg(test)]
mod gpui_settings_tests {
    use super::*;
    use crate::settings_snapshot::{apply_desktop, build};
    use serde_json::Value;

    fn parse(body: &str) -> Value {
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn pending_indicators_follow_the_edit_save_and_recovery_lifecycle() {
        let mut draft = Draft::from_config(&Config::default(), true, "leased");
        let pending = |d: &Draft| Page::ALL.into_iter().filter(|p| d.page_changed(*p)).collect::<Vec<_>>();
        for page in Page::ALL {
            for &field in page.fields() {
                draft.change(field, draft.enabled(field, true));
                assert_eq!(pending(&draft), vec![page], "{field:?}");
                draft.revert();
                assert!(pending(&draft).is_empty());
            }
        }
        draft.extra.shortcut.push('X');
        draft.change(Field::Grid, true);
        assert_eq!(pending(&draft), vec![Page::Desktop, Page::Launcher]);
        draft.revert();
        draft.change(Field::Bar, true);
        draft.begin_save().unwrap();
        draft.receive(Feedback::Saved(Err("Retry".into())));
        assert_eq!(pending(&draft), vec![Page::Desktop]);
        draft.begin_save().unwrap();
        draft.receive(Feedback::Saved(Ok(())));
        assert!(pending(&draft).is_empty());
        draft.receive(Feedback::DockRestored(false));
        assert_eq!(pending(&draft), vec![Page::Desktop]);
    }

    #[test]
    fn direct_picks_follow_the_same_save_guard_and_keep_revert_atomic() {
        let mut draft = Draft::from_config(&Config::default(), false, "off");
        let initial = draft.edit;
        let material = Choice::Material(initial.panel_background).adjacent(true);
        let layout = Choice::Layout(initial.view_mode).adjacent(true);
        draft.select(material);
        draft.select(layout);
        assert_eq!(Choice::current(Field::Material, draft.edit), Some(material));
        assert_eq!(Choice::current(Field::Layout, draft.edit), Some(layout));
        draft.revert();
        assert_eq!(draft.edit, initial);

        draft.select(material);
        let body = parse(&draft.begin_save().unwrap());
        let before = draft.edit;
        draft.select(layout);
        assert_eq!(draft.edit, before);
        assert_eq!(body["cfg"], serde_json::json!({"panelBackground": before.panel_background}));
    }

    #[test]
    fn acrylic_selection_previews_then_persists_without_changing_shell_ownership() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("nex-acrylic-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.config_path = dir.join("config.toml");
        cfg.panel_background = PanelBackground::Black;
        cfg.bar_enabled = false;
        cfg.dock_enabled = Some(true);

        let mut draft = Draft::from_config(&cfg, true, "leased");
        let choice = Choice::Material(PanelBackground::Acrylic);
        draft.select(choice);
        assert_eq!(draft.edit.panel_background, PanelBackground::Acrylic);
        assert_eq!(draft.saved.panel_background, PanelBackground::Black);
        draft.revert();
        assert!(draft.begin_save().is_none());
        assert!(!cfg.config_path.exists());

        draft.select(choice);
        let payload = draft.begin_save().unwrap();
        assert_eq!(parse(&payload)["cfg"], serde_json::json!({"panelBackground":"acrylic"}));
        let updated = apply_desktop(&cfg, &payload, true).unwrap();
        crate::settings_snapshot::save(&updated).unwrap();
        draft.receive(Feedback::Saved(Ok(())));
        let saved: Config = toml::from_str(&std::fs::read_to_string(&cfg.config_path).unwrap()).unwrap();
        std::fs::remove_file(&cfg.config_path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(saved.panel_background, PanelBackground::Acrylic);
        assert_eq!(saved.dock_enabled, Some(true));
        assert!(!saved.bar_enabled);
        assert_eq!(draft.saved.panel_background, saved.panel_background);
        assert!(!crate::overlay::refraction::launcher::requested(saved.panel_background, true));
    }

    #[test]
    fn glass_permission_changes_never_enable_other_sources() {
        let cfg = Config::default();
        for field in [Field::LauncherGlass, Field::DockGlass, Field::AppBarGlass, Field::AppBarDisplay] {
            let mut draft = Draft::from_config(&cfg, false, "off");
            draft.change(field, true);
            let saved = apply_desktop(&cfg, &draft.begin_save().unwrap(), false).unwrap();
            assert_eq!(saved.launcher_glass_display_capture, field == Field::LauncherGlass);
            assert_eq!(saved.dock_glass_display_capture, field == Field::DockGlass);
            assert_eq!(saved.appbar_glass_window_capture, field == Field::AppBarGlass);
            assert_eq!(saved.appbar_glass_display_capture, field == Field::AppBarDisplay);
        }
    }

    #[test]
    fn every_edit_crosses_the_real_desktop_validator_as_one_field() {
        let cfg = Config::default();
        let initial = Values::from_config(&cfg, true);
        let snapshot = parse(&build(&cfg, "light", true, "checking"));
        let fields = serde_json::json!(initial);
        let mut tested = std::collections::HashSet::new();
        for page in Page::ALL {
            for &field in page.fields() {
                let mut draft = Draft::new(initial, "checking");
                draft.change(field, draft.enabled(field, true));
                let body = draft.begin_save().expect("one changed field");
                let payload = parse(&body);
                let patch = payload["cfg"].as_object().unwrap();
                assert_eq!(patch.len(), 1, "{field:?}");
                let key = patch.keys().next().unwrap();
                assert!(tested.insert(key.clone()));
                assert_eq!(snapshot[key.as_str()], fields[key.as_str()]);
                let updated = apply_desktop(&cfg, &body, true).unwrap();
                let dock = updated.dock_enabled.unwrap_or(true);
                assert_eq!(Values::from_config(&updated, dock), draft.edit, "{field:?}");
                assert!(draft.begin_save().is_none());
                draft.receive(Feedback::Saved(Ok(())));
                assert!(!draft.dirty());
            }
        }
        assert!(tested.contains("dockGlassDisplayCapture"));
        assert!(tested.contains("launcherGlassDisplayCapture"));
        assert!(tested.contains("appbarGlassWindowCapture"));
        assert!(tested.contains("appbarGlassDisplayCapture"));
        assert_eq!(tested.len(), 19);
    }

    #[test]
    fn recovery_and_a_concurrent_appbar_change_survive_a_launcher_save() {
        let mut cfg = Config::default();
        let mut draft = Draft::new(Values::from_config(&cfg, true), "leased");
        draft.change(Field::Grid, true);
        draft.receive(Feedback::DockRestored(true));
        cfg.dock_enabled = Some(false);
        cfg.dock_auto_hide = !cfg.dock_auto_hide;
        cfg.bar_enabled = !cfg.bar_enabled;
        let edit = draft.begin_save().unwrap();
        let next = apply_desktop(&cfg, &edit, false).unwrap();
        assert_eq!(next.dock_enabled, Some(false));
        assert_eq!(next.dock_auto_hide, cfg.dock_auto_hide);
        assert_eq!(next.bar_enabled, cfg.bar_enabled);
        assert_ne!(next.grid_view, cfg.grid_view);
        draft.receive(Feedback::Saved(Err("disk full".into())));
        assert!(draft.dirty());
        assert_eq!(draft.error.as_deref(), Some("disk full"));
        assert_eq!(draft.begin_save().unwrap(), edit);
    }

    #[test]
    fn status_is_not_a_save_ack_or_a_claim_that_the_taskbar_is_hidden() {
        let mut draft = Draft::new(Values::from_config(&Config::default(), false), "comparison");
        draft.change(Field::Dock, true);
        assert!(draft.begin_save().is_none());
        draft.receive(Feedback::DockStatus("off"));
        draft.change(Field::Dock, true);
        assert!(draft.begin_save().is_some());
        draft.receive(Feedback::DockStatus("pending"));
        assert!(draft.saving);
        draft.receive(Feedback::Saved(Ok(())));
        assert!(draft.dock_hint().contains("has not hidden"));
        draft.receive(Feedback::DockStatus("leased"));
        assert!(draft.dock_hint().contains("Ctrl+Alt+Shift+F11"));
        draft.receive(Feedback::DockRestored(false));
        assert!(!draft.edit.dock_enabled);
        assert_eq!(parse(&draft.begin_save().unwrap())["cfg"], serde_json::json!({"dockEnabled":false}));
    }

    #[test]
    fn stepper_limits_and_revert() {
        let mut draft = Draft::new(Values::from_config(&Config::default(), false), "off");
        for forward in [true, false] {
            for _ in 0..120 {
                draft.change(Field::Pins, forward);
                draft.change(Field::Results, forward);
            }
            assert_eq!(draft.edit.quick_launch_max_items, if forward { 12 } else { 3 });
            assert_eq!(draft.edit.max_results, if forward { 100 } else { 5 });
        }
        draft.revert();
        assert!(!draft.dirty());
    }

    #[test]
    fn shortcut_is_validated_and_never_resaves_unrelated_roots() {
        let mut cfg = Config::default();
        cfg.discovery_roots = vec![std::path::PathBuf::from(r"Z:\offline")];
        let mut draft = Draft::from_config(&cfg, false, "off");
        draft.set_shortcut("Alt+F4");
        assert!(draft.error.is_some());
        assert!(!draft.dirty());
        draft.set_shortcut("shift+control+space");
        draft.set_shortcut(""); // Escape does not erase the last draft.
        let body = draft.begin_save().unwrap();
        assert_eq!(parse(&body)["cfg"], serde_json::json!({"hotkey":"Ctrl+Shift+Space"}));
        let next = apply_desktop(&cfg, &body, false).unwrap();
        assert_eq!(next.hotkey, "Ctrl+Shift+Space");
        assert_eq!(next.discovery_roots, cfg.discovery_roots);
    }

    #[test]
    fn stale_or_duplicate_root_never_removes_its_successor() {
        let mut cfg = Config::default();
        cfg.discovery_roots = vec![r"C:\one".into(), r"C:\two".into()];
        let mut draft = Draft::from_config(&cfg, false, "off");
        draft.add_folder(r#""c:\ONE\""#);
        assert!(draft.error.is_some());
        assert!(!draft.dirty());
        draft.add_folder("relative");
        assert!(draft.error.is_some());
        assert!(!draft.dirty());
        draft.add_folder(r"C:\three");
        let old = draft.extra.folders[0].id;
        draft.remove_folder(old);
        draft.remove_folder(old);
        assert_eq!(draft.extra.folders.len(), 2);
        assert_eq!(draft.extra.folders[0].path, r"C:\two");
        draft.revert();
        assert!(!draft.dirty());
        draft.remove_folder(0);
        draft.remove_folder(1);
        assert_eq!(draft.extra.folders.len(), 1);
    }

    #[test]
    fn folder_save_round_trip_rechecks_the_filesystem_and_keeps_failed_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.discovery_roots = vec![dir.path().to_owned()];
        let next_root = dir.path().join("to-index");
        let mut draft = Draft::from_config(&cfg, false, "off");
        draft.add_folder(next_root.to_str().unwrap());
        assert!(draft.roots_changed());
        let body = draft.begin_save().unwrap();
        let error = apply_desktop(&cfg, &body, false).unwrap_err();
        draft.receive(Feedback::Saved(Err(error)));
        assert!(draft.roots_changed());
        std::fs::create_dir(&next_root).unwrap();
        let next = apply_desktop(&cfg, &draft.begin_save().unwrap(), false).unwrap();
        assert_eq!(next.discovery_roots, vec![dir.path().to_owned(), next_root]);
        draft.receive(Feedback::Saved(Ok(())));
        assert!(!draft.dirty());
    }
}
