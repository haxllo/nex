//! Quick-settings model for the Dock pill.
//!
//! Rows come from the AppBar Control Center model (`center::Page`); actions
//! are resolved here against the observed machine into owned requests the
//! host executes off the GPUI thread. Audio actions carry the exact device
//! and session identities validated at click time — never a slot guessed
//! back into a name — and are refused wholesale if the observed machine
//! changed under the panel, the same rule the AppBar mixer enforces.
use crate::audio_mixer::{
    AudioDevice,
    checked::{Action, Flow},
    intent::Change,
};
use crate::overlay::bar::native::{
    Hit,
    center::{Page, QuickAction},
    menu_model::{self, Choice, Panel, Rail, Row},
};
use crate::status::Status;
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) enum Request {
    Radio {
        panel: Hit,
        on: bool,
        device_id: String,
    },
    Audio(Action),
    ConnectWifi(String),
    DisconnectWifi,
    Dnd(bool),
    ColourPicker,
    OpenSettings,
    DockAutoHide(bool),
    TrayMenu(&'static str),
    Uri(&'static str),
    ShellShortcut {
        key: u16,
        fallback: &'static str,
    },
}

impl Request {
    pub(crate) fn external(&self) -> bool {
        matches!(
            self,
            Self::OpenSettings | Self::Uri(_) | Self::ShellShortcut { .. } | Self::TrayMenu(_)
        )
    }
}

/// Panel heights follow Smooth's `size()` for the quick pages: the main
/// page is tiles + sliders + tool tiles + footer, network/Bluetooth are a
/// fixed 440, sound grows with devices and sessions (capped). Other pages
/// size from their row count like the app menu.
pub(crate) fn page_height(page: Page, machine: Option<&Status>, dock_auto_hide: bool) -> f32 {
    let content = match page {
        Page::Home => {
            // Smooth's main quick panel: padding + 2 wide rows + sliders +
            // tool grid + footer.
            let sliders = 1. + machine
                .is_some_and(|m| m.brightness.is_some() && m.brightness_generation != 0)
                as u8 as f32;
            32. + 124. + 8. + 12. + sliders * 48. + 132. + 8. + 12. + 36.
        }
        Page::Network | Page::Bluetooth => 440.,
        Page::Calendar => 354.,
        Page::Menu => 32. + 48. + crate::overlay::tray::menu_entries(false).len() as f32 * 42.,
        Page::Power => {
            32. + 48.
                + if machine.is_some_and(|m| m.battery.is_some()) {
                    76.
                } else {
                    0.
                }
                + 4. * 42.
                + 3. * 6.
                // A small tail keeps the last row clear of the rounded bottom
                // edge at fractional DPI.
                + 12.
        }
        Page::Outputs => {
            let (devices, sessions) = machine.map_or((0, 1), |m| {
                (m.output_devices.len(), m.app_volumes.len().max(1))
            });
            (32. + 48. + 28. + devices as f32 * 44. + 44. + sessions as f32 * 56.).min(620.)
        }
        page => match machine {
            Some(m) => {
                let rows = panel(page, m, dock_auto_hide).rows.len() as f32;
                36. + 32. * rows + 12. + 2.
            }
            None => 400.,
        },
    };
    content + super::model::PANEL_BORDER
}

/// The panel's rows for a page. Network rows stay the AppBar model's
/// adapter list plus this layer's scanned networks; the renderer tells a
/// network row from its label (see the view).
pub(crate) fn panel(page: Page, machine: &Status, dock_auto_hide: bool) -> Panel {
    if page == Page::Network {
        return network_panel(machine);
    }
    page.panel(machine, dock_auto_hide)
}

fn network_panel(machine: &Status) -> Panel {
    let radio = menu_model::unique_radio(machine, Hit::Network);
    let count = machine.radios.iter().filter(|r| r.kind == "wifi").count();
    let mut toggle = Row::new(
        "Wi-Fi",
        match (radio, count) {
            (Some(r), _) if r.on => "On",
            (Some(_), _) => "Off",
            (_, n) if n > 1 => "Manage radios in Windows",
            _ => "Not available",
        },
        radio.map(|r| Choice::Radio {
            panel: Hit::Network,
            on: !r.on,
        }),
    );
    toggle.checked = radio.is_some_and(|r| r.on);
    if radio.is_some_and(|r| machine.radio_change_failed(r)) {
        toggle.meta = Some("Change failed — use Windows settings".into());
    }
    let mut rows = vec![toggle];
    let on = radio.is_some_and(|r| r.on);
    if !on {
        rows.push(Row::new("Wi-Fi is off", "", None));
    } else if machine.wifi_networks.is_empty() {
        rows.push(Row::new("Looking for networks…", "", None));
    } else {
        let connected: Vec<_> = machine.wifi_networks.iter().filter(|n| n.connected).collect();
        if !connected.is_empty() {
            rows.push(Row::heading("Connected"));
        }
        for n in &connected {
            rows.push(Row {
                checked: true,
                detail: format!("{}% · {}", n.signal, if n.secure { "Secured" } else { "Open" }),
                ..Row::new(menu_model::shown(&n.ssid), "Connected", None)
            });
        }
        let available: Vec<_> = machine.wifi_networks.iter().filter(|n| !n.connected).collect();
        if !available.is_empty() {
            rows.push(Row::heading("Available networks"));
        }
        for n in &available {
            let detail = format!(
                "{}% · {}{}",
                n.signal,
                if n.secure { "Secured" } else { "Open" },
                if n.known { " · Saved" } else { "" }
            );
            rows.push(Row::new(menu_model::shown(&n.ssid), detail, None));
        }
    }
    rows.push(Row {
        separator: true,
        ..Row::new("Available networks in Windows", "", Some(Choice::Quick(QuickAction::AvailableNetworks)))
    });
    rows.push(Row::new("Wi-Fi settings", "", Some(Choice::WifiSettings)));
    Panel {
        title: "Network",
        badge: "",
        rows,
    }
}

/// Observed audio identities, captured with the panel. An action is only
/// built when a fresh capture of the same machine still matches.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    render: Option<String>,
    capture: Option<String>,
    outs: Vec<Option<String>>,
    ins: Vec<Option<String>>,
    sessions: Vec<Option<String>>,
}

fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 4096
}

fn ids<'a>(values: impl Iterator<Item = &'a str> + Clone) -> Vec<Option<String>> {
    let mut seen = HashSet::new();
    let mut duplicate = HashSet::new();
    for id in values.clone() {
        if !seen.insert(id) {
            duplicate.insert(id);
        }
    }
    values
        .take(24)
        .map(|id| (valid(id) && !duplicate.contains(id)).then(|| id.to_owned()))
        .collect()
}

fn active(list: &[AudioDevice]) -> Option<&AudioDevice> {
    let mut active = list.iter().filter(|d| d.active);
    let device = active.next()?;
    let id = device.id.as_str();
    (active.next().is_none() && valid(id) && list.iter().filter(|d| d.id == id).count() == 1)
        .then_some(device)
}

impl Binding {
    pub(crate) fn new(s: &Status) -> Self {
        Self {
            render: active(&s.output_devices).map(|d| d.id.clone()),
            capture: active(&s.input_devices).map(|d| d.id.clone()),
            outs: ids(s.output_devices.iter().map(|d| d.id.as_str())),
            ins: ids(s.input_devices.iter().map(|d| d.id.as_str())),
            sessions: ids(s.app_volumes.iter().map(|a| a.id.as_str())),
        }
    }

    fn selected(&self, flow: Flow) -> Option<String> {
        match flow {
            Flow::Input => self.capture.clone(),
            Flow::Output => self.render.clone(),
        }
    }

    fn audio(&self, s: &Status, rail: Rail, change: Change) -> Option<Action> {
        if *self != Self::new(s) {
            return None;
        }
        let check = |actual: bool| {
            matches!(change, Change::Level(n) if n <= 100)
                || matches!(change, Change::Mute { was } if was == actual)
        };
        match rail {
            Rail::Output | Rail::Input => {
                let flow = if rail == Rail::Output { Flow::Output } else { Flow::Input };
                let a = if rail == Rail::Output { s.audio? } else { s.microphone? };
                check(a.muted).then_some(Action::Endpoint {
                    flow,
                    default: self.selected(flow)?,
                    change,
                })
            }
            Rail::Session(i) => {
                let id = self.sessions.get(usize::from(i))?.clone()?;
                check(s.app_volumes.get(usize::from(i))?.muted).then_some(Action::Session {
                    default: self.render.clone()?,
                    id,
                    change,
                })
            }
            Rail::Brightness => None,
        }
    }

    fn select(&self, s: &Status, flow: Flow, slot: u8) -> Option<Action> {
        if *self != Self::new(s) {
            return None;
        }
        let previous = self.selected(flow)?;
        let requested = match flow {
            Flow::Output => &self.outs,
            Flow::Input => &self.ins,
        }
        .get(usize::from(slot))?
        .clone()?;
        (previous != requested).then_some(Action::Select {
            flow,
            previous,
            requested,
        })
    }
}

pub(crate) fn level_request(
    machine: &Status,
    binding: &Binding,
    rail: Rail,
    value: u8,
) -> Option<Request> {
    binding
        .audio(machine, rail, Change::Level(value))
        .map(Request::Audio)
}

/// Resolve a panel choice against the observed machine. Navigation and
/// level drags are handled by the view itself and never reach here.
pub(crate) fn request_for(
    choice: Choice,
    machine: &Status,
    binding: &Binding,
) -> Option<Request> {
    match choice {
        Choice::Radio { panel, on } => {
            let radio = menu_model::unique_radio(machine, panel)?;
            (radio.on != on && !radio.device_id.is_empty()).then(|| Request::Radio {
                panel,
                on,
                device_id: radio.device_id.clone(),
            })
        }
        Choice::AudioMute { rail, was } => binding
            .audio(machine, rail, Change::Mute { was })
            .map(Request::Audio),
        Choice::Device { flow, slot } => binding.select(machine, flow, slot).map(Request::Audio),
        Choice::Quick(action) => {
            use QuickAction::*;
            Some(match action {
                Settings => Request::OpenSettings,
                AvailableNetworks => Request::Uri("ms-availablenetworks:"),
                MicrophonePrivacy => Request::Uri("ms-settings:privacy-microphone"),
                AdvancedDisplay => Request::Uri("ms-settings:display-advanced"),
                Snip => Request::Uri("ms-screenclip:"),
                Calculator => Request::Uri("calculator:"),
                Clock => Request::Uri("ms-clock:"),
                Focus => Request::Uri("ms-settings:quiethours"),
                NightLight => Request::Uri("ms-settings:nightlight"),
                VolumeMixer => Request::Uri("ms-settings:apps-volume"),
                Power => Request::Uri("ms-settings:powersleep"),
                Cast => Request::ShellShortcut {
                    key: b'K' as u16,
                    fallback: "ms-settings:display",
                },
                TaskView => Request::ShellShortcut {
                    key: 0x09,
                    fallback: "ms-settings:multitasking",
                },
            })
        }
        Choice::Nex("settings") => Some(Request::OpenSettings),
        Choice::Nex(
            id @ ("open" | "all-apps" | "updates" | "game-mode" | "lock" | "sleep" | "restart" | "shutdown" | "sign-out" | "quit"),
        ) => Some(Request::TrayMenu(id)),
        Choice::DateTimeSettings => Some(Request::Uri("ms-settings:dateandtime")),
        Choice::DockAutoHide(on) => Some(Request::DockAutoHide(on)),
        Choice::WifiSettings => Some(Request::Uri("ms-settings:network-wifi")),
        Choice::Windows(hit) => Some(Request::Uri(match hit {
            Hit::Sound => "ms-settings:sound",
            Hit::Display => "ms-settings:display",
            Hit::Network => "ms-settings:network-status",
            Hit::Bluetooth => "ms-settings:bluetooth",
            Hit::Clock => "ms-settings:notifications",
            _ => return None,
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{Audio, RadioSwitch};

    fn machine() -> Status {
        let mut s = Status::default();
        s.audio = Some(Audio { percent: 64, muted: false });
        s.output_devices = vec![
            AudioDevice { id: "out-a".into(), name: "Speakers".into(), active: true },
            AudioDevice { id: "out-b".into(), name: "Headphones".into(), active: false },
        ];
        s.radios = vec![RadioSwitch {
            kind: "wifi".into(),
            name: "Wi-Fi".into(),
            on: true,
            device_id: "radio-1".into(),
            controllable: true,
        }];
        s
    }

    #[test]
    fn radio_request_captures_the_observed_device_and_rejects_stale_intent() {
        let s = machine();
        let binding = Binding::new(&s);
        let req = request_for(
            Choice::Radio { panel: Hit::Network, on: false },
            &s,
            &binding,
        );
        assert!(matches!(
            req,
            Some(Request::Radio { on: false, ref device_id, .. }) if device_id == "radio-1"
        ));
        // Already in the requested state: no request.
        assert!(request_for(
            Choice::Radio { panel: Hit::Network, on: true },
            &s,
            &binding
        )
        .is_none());
    }

    #[test]
    fn main_and_detail_pages_keep_smooth_heights_and_controls() {
        let mut s = machine();
        assert_eq!(page_height(Page::Network, Some(&s), false), 442.);
        s.brightness = Some(50);
        s.brightness_generation = 1;
        assert_eq!(page_height(Page::Bluetooth, Some(&s), false), 442.);
        let dark = page_height(Page::Home, Some(&s), false);
        assert_eq!(dark, 462.);
        assert_eq!(
            page_height(Page::Power, Some(&s), false),
            32. + 48. + 4. * 42. + 3. * 6. + 12. + 2.
        );
        assert_eq!(page_height(Page::Calendar, Some(&s), false), 356.);
        assert!(page_height(Page::Menu, Some(&s), false) > 400.);
        let mut no_brightness = s.clone();
        no_brightness.brightness = None;
        no_brightness.brightness_generation = 0;
        assert_eq!(page_height(Page::Home, Some(&no_brightness), false), 414.);
        let focus = request_for(Choice::Quick(QuickAction::Focus), &s, &Binding::new(&s));
        assert!(matches!(focus, Some(Request::Uri("ms-settings:quiethours"))));
        let night = request_for(Choice::Quick(QuickAction::Cast), &s, &Binding::new(&s));
        assert!(matches!(night, Some(Request::ShellShortcut { .. })));
        let date = request_for(Choice::DateTimeSettings, &s, &Binding::new(&s));
        assert!(matches!(date, Some(Request::Uri("ms-settings:dateandtime"))));
        let menu = request_for(Choice::Nex("open"), &s, &Binding::new(&s));
        assert!(matches!(menu, Some(Request::TrayMenu("open"))));
    }

    #[test]
    fn audio_level_carries_the_observed_default_and_dies_when_the_machine_changes() {
        let s = machine();
        let binding = Binding::new(&s);
        let req = level_request(&s, &binding, Rail::Output, 30);
        assert!(matches!(
            req,
            Some(Request::Audio(Action::Endpoint {
                flow: Flow::Output,
                ref default,
                change: Change::Level(30)
            })) if default == "out-a"
        ));
        let mut changed = s.clone();
        changed.output_devices[0].active = false;
        changed.output_devices[1].active = true;
        assert!(level_request(&changed, &binding, Rail::Output, 30).is_none());
        let select = request_for(
            Choice::Device { flow: Flow::Output, slot: 1 },
            &s,
            &binding,
        );
        assert!(matches!(
            select,
            Some(Request::Audio(Action::Select {
                flow: Flow::Output,
                ref previous,
                ref requested
            })) if previous == "out-a" && requested == "out-b"
        ));
    }
}
