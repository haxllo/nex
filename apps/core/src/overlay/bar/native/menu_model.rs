//! Only the open popup's display projection goes to GPUI. The OS radio ID
//! stays with the AppBar owner, and no action contains an SSID/device name.
use super::{Hit, center::Page};
use crate::{
    overlay::tray,
    status::{RadioSwitch, Status},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rail {
    Brightness,
    Output,
    Input,
    Session(u8),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Tray(usize, bool),
    Overflow(usize),
    RestoreTaskbar,
    ClockTab(bool),
    Navigate(Page),
    Media(super::center::MediaButton),
    Quick(super::center::QuickAction),
    Nex(&'static str),
    DockAutoHide(bool),
    AudioMute {
        rail: Rail,
        was: bool,
    },
    Device {
        flow: crate::audio_mixer::checked::Flow,
        slot: u8,
    },
    Level(Rail),
    Windows(Hit),
    WifiSettings,
    NotificationAccess,
    DateTimeSettings,
    Dismiss(u8),
    ClearShown,
    Radio {
        panel: Hit,
        on: bool,
    },
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub tray_icon: Option<std::sync::Arc<Vec<u8>>>,
    pub bluetooth_class: Option<u32>,
    pub meta: Option<String>,
    pub label: String,
    pub detail: String,
    pub separator: bool,
    pub checked: bool,
    pub choice: Option<Choice>,
    pub heading: bool,
    pub level: Option<u8>,
}
impl Row {
    pub(super) fn new(
        label: impl Into<String>,
        detail: impl Into<String>,
        choice: Option<Choice>,
    ) -> Self {
        Self {
            tray_icon: None,
            bluetooth_class: None,
            meta: None,
            label: label.into(),
            detail: detail.into(),
            separator: false,
            checked: false,
            choice,
            heading: false,
            level: None,
        }
    }
    pub(super) fn heading(s: &str) -> Self {
        Self {
            heading: true,
            ..Self::new(s, "", None)
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Panel {
    pub title: &'static str,
    pub badge: &'static str,
    pub rows: Vec<Row>,
}
// A menu can contain private notification text. Never print row contents.
impl std::fmt::Debug for Panel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Panel")
            .field("title", &self.title)
            .field("row_count", &self.rows.len())
            .finish()
    }
}
pub(super) fn kind(hit: Hit) -> Option<&'static str> {
    match hit {
        Hit::Network => Some("wifi"),
        Hit::Bluetooth => Some("bluetooth"),
        _ => None,
    }
}
pub(super) fn unique_radio(machine: &Status, hit: Hit) -> Option<&RadioSwitch> {
    let kind = kind(hit)?;
    let mut radios = machine.radios.iter().filter(|r| r.kind == kind);
    let one = radios.next()?;
    (radios.next().is_none() && one.controllable && !one.device_id.is_empty()).then_some(one)
}
pub(super) fn shown(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(180).collect()
}
pub(super) fn capture(hit: Hit, game_mode: bool, machine: &Status) -> Panel {
    capture_with_settings(hit, game_mode, machine, false)
}
pub(super) fn capture_with_settings(
    hit: Hit,
    game_mode: bool,
    machine: &Status,
    dock_auto_hide: bool,
) -> Panel {
    if hit == Hit::Tray {
        return super::system_tray::panel("Reading system tray…");
    }
    if hit == Hit::Controls {
        return Page::Home.panel(machine, dock_auto_hide);
    }
    if hit == Hit::Clock {
        return super::calendar::panel(&crate::status::notifications::policy::View::Checking);
    }
    if hit == Hit::Sound {
        return super::sound::panel(machine);
    }
    if hit == Hit::Display {
        let mut rows = Vec::new();
        if let Some(level) = machine
            .brightness
            .filter(|_| machine.brightness_generation != 0)
        {
            rows.push(Row {
                level: Some(level),
                ..Row::new("Brightness", "", Some(Choice::Level(Rail::Brightness)))
            });
        } else {
            rows.push(Row::new("Brightness", "Unavailable", None));
        }
        rows.push(Row {
            separator: true,
            ..Row::new(
                "Night light",
                "",
                Some(Choice::Quick(super::center::QuickAction::NightLight)),
            )
        });
        rows.push(Row::new("Display settings", "", Some(Choice::Windows(hit))));
        rows.push(Row::new(
            "Advanced display",
            "",
            Some(Choice::Quick(super::center::QuickAction::AdvancedDisplay)),
        ));
        rows.push(Row {
            separator: true,
            ..Row::new(
                "Dock auto-hide",
                "",
                Some(Choice::DockAutoHide(!dock_auto_hide)),
            )
        });
        return Panel {
            title: "Display",
            badge: "",
            rows,
        };
    }
    if hit == Hit::Menu {
        let mut rows = Vec::new();
        let entries = tray::menu_entries(game_mode);
        for (id, label) in [
            ("open", "Open launcher"),
            ("all-apps", "All apps"),
            ("settings", "Settings"),
            ("updates", "Check for updates"),
            ("game-mode", "Game mode"),
            ("lock", "Lock screen"),
            ("sleep", "Sleep"),
            ("restart", "Restart"),
            ("shutdown", "Shut down"),
            ("sign-out", "Sign out"),
            ("quit", "Quit Nex"),
        ] {
            if let Some(entry) = entries
                .iter()
                .find(|e| e.id == id && (e.on_bar || e.id == "open"))
            {
                rows.push(Row {
                    separator: matches!(id, "game-mode" | "lock" | "quit"),
                    checked: entry.checked,
                    ..Row::new(label, "", Some(Choice::Nex(entry.id)))
                });
            }
        }
        return Panel {
            title: "Workspace",
            badge: "",
            rows,
        };
    }
    let network = hit == Hit::Network;
    let title = if network { "Network" } else { "Bluetooth" };
    let radio = unique_radio(machine, hit);
    let count = machine
        .radios
        .iter()
        .filter(|r| Some(r.kind) == kind(hit))
        .count();
    let badge = if network {
        if machine.network {
            "Online"
        } else if machine
            .networks
            .iter()
            .any(|a| a.connected || a.link_up || a.ssid.is_some())
        {
            "Local"
        } else {
            "Offline"
        }
    } else {
        match (radio, count) {
            (Some(r), _) if r.on => "On",
            (Some(_), _) => "Off",
            (_, n) if n > 1 => "Multiple radios",
            _ => "Unavailable",
        }
    };
    let mut toggle = Row::new(
        if network { "Wi-Fi" } else { "Bluetooth" },
        match (radio, count) {
            (Some(r), _) if r.on => "On",
            (Some(_), _) => "Off",
            (_, n) if n > 1 => "Manage radios in Windows",
            _ => "Not available",
        },
        radio.map(|r| Choice::Radio {
            panel: hit,
            on: !r.on,
        }),
    );
    toggle.checked = radio.is_some_and(|r| r.on);
    if radio.is_some_and(|r| machine.radio_change_failed(r)) {
        toggle.meta = Some("Change failed · use Windows settings".into());
    }
    let mut rows = vec![toggle];
    // A bounded display projection never drops the Settings route. Overflows
    // are disclosed rather than silently passing a huge inventory to the UI.
    const MAX: usize = 64;
    if network {
        if machine.networks.is_empty() {
            rows.push(Row::new("No network adapters reported", "", None));
        }
        let mut left = MAX;
        for connected in [true, false] {
            let group = machine
                .networks
                .iter()
                .filter(|a| (a.connected || a.link_up || a.ssid.is_some()) == connected);
            if left == 0 || group.clone().next().is_none() {
                continue;
            }
            rows.push(Row::heading(if connected {
                "Connected adapters"
            } else {
                "Other adapters"
            }));
            for adapter in group.take(left) {
                let label = adapter
                    .ssid
                    .as_deref()
                    .filter(|s| adapter.kind == "wifi" && !s.is_empty())
                    .unwrap_or(&adapter.name);
                let kind = match adapter.kind {
                    "wifi" => "Wi-Fi",
                    "ethernet" => "Wired",
                    _ => "Network",
                };
                let state = if adapter.connected {
                    "In use"
                } else if adapter.ssid.is_some() || adapter.link_up {
                    "Link up"
                } else {
                    "Not connected"
                };
                // These are adapter reports, not scan results or selectable
                // networks. Use the explicit Windows route to connect.
                let mut row = Row::new(shown(label), state, None);
                row.meta = Some(kind.into());
                rows.push(row);
                left -= 1;
            }
        }
        if machine.networks.len() > MAX {
            rows.push(Row::new(
                format!(
                    "{} more adapters in Windows Settings",
                    machine.networks.len() - MAX
                ),
                "",
                None,
            ));
        }
        if count > 0 || machine.networks.iter().any(|a| a.kind == "wifi") {
            rows.push(Row {
                separator: true,
                ..Row::new(
                    "Available networks",
                    "",
                    Some(Choice::Quick(super::center::QuickAction::AvailableNetworks)),
                )
            });
            rows.push(Row::new("Wi-Fi settings", "", Some(Choice::WifiSettings)));
        }
    } else {
        if count > 1 {
            rows.push(Row::new("For all radios, see Bluetooth settings", "", None));
        }
        if radio.is_some_and(|r| !r.on) {
            rows.push(Row::new("Bluetooth is off", "", None));
        } else if machine.bluetooth_devices.is_empty() {
            rows.push(Row::new("No classic devices reported", "", None));
        } else {
            for status in ["Connected", "Paired", "Remembered"] {
                let mut heading = false;
                for d in machine.bluetooth_devices.iter().take(MAX) {
                    let state = if d.connected {
                        "Connected"
                    } else if d.paired {
                        "Paired"
                    } else {
                        "Remembered"
                    };
                    if state != status {
                        continue;
                    }
                    if !heading {
                        rows.push(Row::heading(status));
                        heading = true;
                    }
                    rows.push(Row {
                        bluetooth_class: Some(d.class),
                        ..Row::new(shown(&d.name), state, None)
                    });
                }
            }
            if machine.bluetooth_devices.len() > MAX {
                rows.push(Row::new("More devices in Windows Settings", "", None));
            }
        }
    }
    rows.push(Row {
        separator: true,
        ..Row::new(
            if network {
                "Network settings"
            } else {
                "Bluetooth settings"
            },
            "",
            Some(Choice::Windows(hit)),
        )
    });
    Panel { title, badge, rows }
}
/// Content changes may retain the same semantic control. Never transfer
/// focus across a page, binding change or a new batch of notification slots.
pub(super) fn next_focus(rows: &[Row], selected: Option<Choice>, reset: bool) -> Option<usize> {
    let choice = selected?;
    if reset || matches!(choice, Choice::Dismiss(_) | Choice::ClearShown) {
        return None;
    }
    rows.iter().position(|r| match (choice, r.choice) {
        // A confirmed toggle changes its next intent, not its identity.
        (Choice::Radio { panel, .. }, Some(Choice::Radio { panel: new, .. })) => panel == new,
        (Choice::AudioMute { rail, .. }, Some(Choice::AudioMute { rail: new, .. })) => rail == new,
        (Choice::DockAutoHide(_), Some(Choice::DockAutoHide(_))) => true,
        _ => r.choice == Some(choice),
    })
}

pub(super) fn selectable(rows: &[Row], current: Option<usize>, forward: bool) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let mut cursor = current;
    for _ in 0..rows.len() {
        cursor = super::menu_policy::step(cursor, rows.len(), forward);
        if rows.get(cursor?).is_some_and(|r| r.choice.is_some()) {
            return cursor;
        }
    }
    None
}
pub(super) fn radio_action<'a>(
    hit: Hit,
    requested: Hit,
    on: bool,
    displayed_id: Option<&str>,
    machine: &'a Status,
) -> Option<&'a RadioSwitch> {
    let radio = unique_radio(machine, hit)?;
    (hit == requested && Some(radio.device_id.as_str()) == displayed_id && radio.on != on)
        .then_some(radio)
}
#[cfg(test)]
mod gpui_native_connectivity_tests {
    use super::*;
    fn radio(id: &str, on: bool) -> RadioSwitch {
        RadioSwitch {
            kind: "wifi",
            name: "fixture".into(),
            on,
            device_id: id.into(),
            controllable: true,
        }
    }
    #[test]
    fn display_without_a_verified_physical_monitor_keeps_settings_and_dock_actions_only() {
        let mut machine = Status::default();
        machine.brightness = Some(49);
        for valid in [false, true] {
            machine.brightness_generation = if valid { 8 } else { 0 };
            let p = capture_with_settings(Hit::Display, false, &machine, true);
            assert_eq!(
                p.rows
                    .iter()
                    .any(|r| r.choice == Some(Choice::Level(Rail::Brightness))
                        && r.level == Some(49)),
                valid
            );
            assert!(
                p.rows
                    .iter()
                    .any(|r| r.choice == Some(Choice::DockAutoHide(false)))
            );
            assert!(
                p.rows
                    .iter()
                    .any(|r| r.choice == Some(Choice::Windows(Hit::Display)))
            );
        }
    }
    #[test]
    fn stale_missing_and_ambiguous_hardware_never_authorizes_a_toggle() {
        let mut s = Status::default();
        for radios in [
            vec![],
            vec![radio("other", true)],
            vec![radio("old", false)],
            vec![RadioSwitch {
                controllable: false,
                ..radio("old", true)
            }],
            vec![radio("old", true), radio("other", true)],
        ] {
            s.radios = radios;
            assert!(radio_action(Hit::Network, Hit::Network, false, Some("old"), &s).is_none());
            assert!(
                capture(Hit::Network, false, &s)
                    .rows
                    .iter()
                    .any(|r| r.choice == Some(Choice::Windows(Hit::Network)))
            );
        }
        s.radios = vec![radio("old", true)];
        assert!(radio_action(Hit::Network, Hit::Network, false, Some("old"), &s).is_some());
        assert!(radio_action(Hit::Bluetooth, Hit::Network, false, Some("old"), &s).is_none());
        assert!(!serde_json::to_string(&s.radios).unwrap().contains("old"));
        assert!(!format!("{:?}", s.radios).contains("old"));
    }
    #[test]
    fn a_confirmed_toggle_retains_focus_only_for_the_same_binding() {
        let before = Choice::Radio {
            panel: Hit::Network,
            on: true,
        };
        let rows = [
            Row::new(
                "Bluetooth",
                "",
                Some(Choice::Radio {
                    panel: Hit::Bluetooth,
                    on: false,
                }),
            ),
            Row::new(
                "Wi-Fi",
                "",
                Some(Choice::Radio {
                    panel: Hit::Network,
                    on: false,
                }),
            ),
        ];
        assert_eq!(next_focus(&rows, Some(before), false), Some(1));
        assert_eq!(next_focus(&rows, Some(before), true), None);
    }
    #[test]
    fn read_only_rows_are_not_clickable_and_keyboard_skips_them() {
        let mut s = Status::default();
        s.bluetooth_devices = vec![crate::status::BluetoothDevice {
            class: 0,
            name: "paired speaker".into(),
            connected: false,
            paired: true,
        }];
        let p = capture(Hit::Bluetooth, false, &s);
        let index = selectable(&p.rows, None, true).unwrap();
        assert_eq!(p.rows[index].choice, Some(Choice::Windows(Hit::Bluetooth)));
        assert_eq!(selectable(&p.rows, Some(index), true), Some(index));
        assert!(
            p.rows
                .iter()
                .find(|r| r.label == "paired speaker")
                .unwrap()
                .choice
                .is_none()
        );
    }
    #[test]
    fn an_adapter_is_not_an_internet_probe_and_a_paired_device_is_not_claimed_connected() {
        use crate::status::NetworkAdapter;
        let mut s = Status::default();
        s.networks.push(NetworkAdapter {
            name: "Adapter".into(),
            kind: "wifi",
            ssid: Some("Fixture SSID".into()),
            connected: true,
            link_up: true,
        });
        let p = capture(Hit::Network, false, &s);
        assert_eq!(p.badge, "Local");
        assert!(
            p.rows
                .iter()
                .find(|r| r.label == "Fixture SSID")
                .unwrap()
                .choice
                .is_none()
        );
        s.network = true;
        assert_eq!(capture(Hit::Network, false, &s).badge, "Online");
    }
    #[test]
    fn network_rows_never_masquerade_as_selectable_ssids() {
        let mut s = Status::default();
        s.networks.push(crate::status::NetworkAdapter {
            name: "Wi-Fi adapter".into(),
            kind: "wifi",
            ssid: None,
            connected: false,
            link_up: false,
        });
        s.networks.push(crate::status::NetworkAdapter {
            name: "Ethernet".into(),
            kind: "ethernet",
            ssid: None,
            connected: false,
            link_up: true,
        });
        let p = capture(Hit::Network, false, &s);
        assert_eq!(p.badge, "Local");
        assert!(
            p.rows
                .iter()
                .any(|r| r.label == "Other adapters" && r.heading)
        );
        assert!(p.rows.iter().any(|r| r.label == "Wi-Fi adapter"
            && r.choice.is_none()
            && r.detail == "Not connected"));
        assert!(
            p.rows
                .iter()
                .any(|r| r.label == "Ethernet" && r.choice.is_none() && r.detail == "Link up")
        );
        assert!(
            p.rows
                .iter()
                .any(|r| r.choice == Some(Choice::WifiSettings))
        );
        assert!(
            p.rows
                .iter()
                .any(|r| r.choice == Some(Choice::Windows(Hit::Network)))
        );
    }

    #[test]
    fn bluetooth_connection_and_radio_state_are_not_inferred_from_names() {
        let mut s = Status::default();
        s.radios = vec![RadioSwitch {
            kind: "bluetooth",
            ..radio("bt", true)
        }];
        s.bluetooth_devices = vec![
            crate::status::BluetoothDevice {
                class: 0x0414,
                name: "Speaker".into(),
                connected: true,
                paired: true,
            },
            crate::status::BluetoothDevice {
                class: 0x0540,
                name: "Keyboard".into(),
                connected: false,
                paired: true,
            },
            crate::status::BluetoothDevice {
                class: 0,
                name: "Unknown device".into(),
                connected: false,
                paired: false,
            },
        ];
        let p = capture(Hit::Bluetooth, false, &s);
        assert!(p.rows[0].checked);
        assert_eq!(
            p.rows
                .iter()
                .filter_map(|r| r.bluetooth_class)
                .collect::<Vec<_>>(),
            [0x0414, 0x0540, 0]
        );
        for (label, detail) in [
            ("Speaker", "Connected"),
            ("Keyboard", "Paired"),
            ("Unknown device", "Remembered"),
        ] {
            assert!(
                p.rows
                    .iter()
                    .any(|r| r.label == label && r.detail == detail && r.choice.is_none())
            );
        }
        s.radios[0].on = false;
        let p = capture(Hit::Bluetooth, false, &s);
        assert!(!p.rows[0].checked);
        assert!(!p.rows.iter().any(|r| r.label == "Speaker"));
    }
}
