//! The renderers consume the same Rust state. Only the WebView adapter needs
//! to serialise it; neither a renderer nor the fallback should probe Windows.

use super::{BAR_MENU_AREA_DIP, BarConfig, BarTheme, bar_theme};
use crate::{overlay::tray, status::Status};
use serde::Serialize;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct MenuRow {
    pub(crate) id: &'static str,
    pub(crate) label: String,
    pub(crate) separator: bool,
    pub(crate) checked: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BarPresentation<'a> {
    #[serde(flatten)]
    pub(crate) palette: BarTheme,
    pub(crate) menu_room: i32,
    pub(crate) native: bool,
    pub(crate) popup_acrylic: bool,
    pub(crate) popup_glass_rect: Option<[i32; 4]>,
    pub(crate) glass_light: bool,
    pub(crate) glass_ink: u8,
    pub(crate) status: &'a Status,
    pub(crate) update: Option<&'a str>,
    pub(crate) dock_auto_hide: bool,
    pub(crate) menu: Vec<MenuRow>,
}

impl<'a> BarPresentation<'a> {
    pub(crate) fn new(
        config: &'a BarConfig,
        status: &'a Status,
        native: bool,
        light: bool,
        ink: u8,
    ) -> Self {
        Self {
            palette: bar_theme(config),
            menu_room: BAR_MENU_AREA_DIP,
            popup_acrylic: false,
            popup_glass_rect: None,
            native,
            glass_light: native && light,
            glass_ink: if native { ink } else { 0 },
            status,
            update: config.update.as_deref(),
            dock_auto_hide: config.dock_auto_hide,
            menu: tray::menu_entries(config.game_mode)
                .into_iter()
                .filter(|entry| entry.on_bar)
                .map(|entry| MenuRow {
                    id: entry.id,
                    label: entry.label,
                    separator: entry.separator_before,
                    checked: entry.checked,
                })
                .collect(),
        }
    }

    pub(crate) fn capture(config: &'a BarConfig, status: &'a Status, native: bool) -> Self {
        use crate::overlay::refraction::{bar_glass_ink, bar_glass_light};
        let (light, ink) = if native && config.background == crate::config::PanelBackground::Glass {
            // Theme wash is on the compositor underlay, not measured from the DXGI mirror.
            (config.theme == crate::overlay::model::Theme::Light, 100)
        } else if native {
            (bar_glass_light(), bar_glass_ink())
        } else {
            (false, 0)
        };
        Self::new(config, status, native, light, ink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::PanelBackground, overlay::model::Theme};
    use serde_json::json;

    fn config() -> BarConfig {
        BarConfig {
            enabled: true,
            game_mode: false,
            dock_auto_hide: true,
            update: Some("fixture-version".into()),
            background: PanelBackground::Black,
            theme: Theme::Light,
        }
    }

    #[test]
    fn fallback_keeps_its_wire_shape_and_null_capabilities() {
        let config = config();
        let status = Status::default();
        let model = BarPresentation::new(&config, &status, false, true, 77);
        let seed = serde_json::to_value(&model).unwrap();
        let update = serde_json::to_value(super::super::BarMessage {
            t: "barState",
            v: model,
        })
        .unwrap();
        assert_eq!(update, json!({"t":"barState", "v":seed}));
        assert_eq!(seed["theme"], "light");
        assert_eq!(seed["popupTheme"], "dark");
        assert_eq!(seed["popupAcrylic"], false);
        assert_eq!(seed["material"], "opaque");
        assert_eq!(seed["surface"], "#121212");
        assert_eq!(seed["foreground"], "#c8c8c8");
        assert_eq!(seed["height"], super::super::BAR_HEIGHT_DIP);
        assert_eq!(seed["menuRoom"], BAR_MENU_AREA_DIP);
        assert_eq!(seed["dockAutoHide"], true);
        assert_eq!(seed["update"], "fixture-version");
        assert_eq!(seed["glassLight"], false);
        assert_eq!(seed["glassInk"], 0);
        assert_eq!(
            seed["status"],
            json!({
                "battery":null,"network":false,"networks":[],"bluetooth":false,
                "bluetoothDevices":[],"audio":null,"microphone":null,
                "privacy":{"microphone":false,"camera":false},"radios":[],
                "brightness":null,"dnd":false,"notifications":[],"notificationsAvailable":null,
                "appVolumes":[],"outputDevices":[],"inputDevices":[]
            })
        );
    }

    #[test]
    fn popup_palette_tracks_its_saved_surface_not_the_strip_sample() {
        for config_theme in [Theme::Light, Theme::Dark] {
            for background in [
                PanelBackground::Black,
                PanelBackground::White,
                PanelBackground::Acrylic,
                PanelBackground::Glass,
            ] {
                let want = match background {
                    PanelBackground::Black => "dark",
                    PanelBackground::White => "light",
                    _ if config_theme == Theme::Light => "light",
                    _ => "dark",
                };
                let cfg = BarConfig {
                    background,
                    theme: config_theme,
                    ..config()
                };
                for wallpaper_light in [true, false] {
                    let status = Status::default();
                    let model = BarPresentation::new(&cfg, &status, true, wallpaper_light, 80);
                    assert_eq!(model.palette.popup_theme, want);
                    assert!(
                        !model.popup_acrylic,
                        "a live strip cannot confer popup DWM readiness"
                    );
                }
            }
        }
    }

    #[test]
    fn host_alone_decides_menu_rows_and_glass_readings() {
        let config = BarConfig {
            game_mode: true,
            update: None,
            ..config()
        };
        let status = Status::default();
        let snapshot = BarPresentation::new(&config, &status, true, true, 77);
        assert!(snapshot.update.is_none());
        assert!(snapshot.glass_light);
        assert_eq!(snapshot.glass_ink, 77);
        assert!(!snapshot.menu.iter().any(|row| row.id == "open"));
        let game = snapshot
            .menu
            .iter()
            .find(|row| row.id == "game-mode")
            .unwrap();
        assert!(game.checked && game.separator);
        assert_eq!(game.label, "Game Mode: On");
    }
}
