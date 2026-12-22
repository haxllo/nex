//! Navigation is separate from hardware intent. Only explicitly opening a
//! detail puts its bindings in the lease. The overview cannot set anything.
use super::{
    Hit,
    menu_model::{self, Choice, Panel, Row},
    sound,
};
use crate::status::Status;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Home,
    Outputs,
    Mixer,
    Display,
    Network,
    Bluetooth,
}

fn route(label: &str, detail: impl Into<String>, dest: Page) -> Row {
    Row::new(label, detail, Some(Choice::Navigate(dest)))
}

/// Only present the system default while the mic is open. A mic session
/// isn't proof of a call, and an app can route its audio independently.
pub(super) fn mic_output(machine: &Status) -> Option<String> {
    if machine.privacy.microphone && machine.audio.is_some() {
        sound::default_name(&machine.output_devices)
    } else {
        None
    }
}

impl Page {
    pub(super) fn source(self) -> Hit {
        match self {
            Self::Home => Hit::Controls,
            Self::Outputs | Self::Mixer => Hit::Sound,
            Self::Network => Hit::Network,
            Self::Bluetooth => Hit::Bluetooth,
            Self::Display => Hit::Display,
        }
    }

    pub(super) fn overview(self) -> bool {
        matches!(self, Self::Home | Self::Outputs)
    }

    // Keyboard order includes the fixed header: two connection shortcuts
    // on the overview, one Back action inside each detail.
    pub(super) fn header_len(self) -> usize {
        if self.overview() { 2 } else { 1 }
    }

    pub(super) fn panel(self, machine: &Status, dock_auto_hide: bool) -> Panel {
        if !self.overview() {
            let mut detail =
                menu_model::capture_with_settings(self.source(), false, machine, dock_auto_hide);
            detail.rows.insert(0, route("Controls", "", Self::Home));
            return detail;
        }

        let expanded = self == Self::Outputs;
        let mut network = route("Network", "", Self::Network);
        network.detail = if machine.network {
            "Online".into()
        } else if machine.networks.iter().any(|a| a.connected) {
            "Local".into()
        } else {
            "Offline".into()
        };
        let mut bluetooth = route("Bluetooth", "", Self::Bluetooth);
        bluetooth.detail = match menu_model::unique_radio(machine, Hit::Bluetooth) {
            Some(radio) if radio.on => "On".into(),
            Some(_) => "Off".into(),
            None => "Unavailable".into(),
        };
        let mut rows = vec![network, bluetooth];
        let volume = match machine.audio {
            Some(a) if a.muted => "Muted".to_string(),
            Some(a) => format!("{}%", a.percent.min(100)),
            None => String::new(),
        };
        let mut output = route(
            "Sound",
            volume,
            if expanded { Self::Home } else { Self::Outputs },
        );
        if !expanded {
            output.meta = Some(
                sound::default_name(&machine.output_devices)
                    .unwrap_or_else(|| "No default output".into()),
            );
        }
        rows.push(output);
        if expanded {
            sound::output_rows(&mut rows, machine);
        }
        let mut mixer = route("Mixer and microphone", "", Self::Mixer);
        mixer.separator = true;
        if !expanded {
            mixer.meta = Some(
                sound::default_name(&machine.input_devices)
                    .unwrap_or_else(|| "App volume and input".into()),
            );
        }
        rows.push(mixer);
        let brightness = machine
            .brightness
            .filter(|_| machine.brightness_generation != 0);
        let mut display = route(
            "Display",
            brightness
                .map(|n| format!("{}%", n.min(100)))
                .unwrap_or_default(),
            Self::Display,
        );
        if !expanded {
            display.meta = Some(
                if brightness.is_some() {
                    "Brightness and dock"
                } else {
                    "Dock and display settings"
                }
                .into(),
            );
        }
        rows.push(display);
        Panel {
            title: "Controls",
            badge: "",
            rows,
        }
    }
}

#[cfg(test)]
mod gpui_control_center_tests {
    use super::*;
    use crate::{
        audio_mixer::{AudioDevice, checked::Flow},
        status::Audio,
    };

    fn sample() -> Status {
        Status {
            audio: Some(Audio {
                percent: 64,
                muted: false,
            }),
            output_devices: vec![
                AudioDevice {
                    id: "a".into(),
                    name: "Speakers".into(),
                    active: true,
                },
                AudioDevice {
                    id: "b".into(),
                    name: "Headphones".into(),
                    active: false,
                },
            ],
            ..Default::default()
        }
    }
    #[test]
    fn home_only_navigates_and_every_detail_has_a_way_back() {
        let s = sample();
        let p = Page::Home.panel(&s, false);
        assert_eq!(p.rows.len(), 5);
        assert_eq!(p.rows[2].meta.as_deref(), Some("Speakers"));
        assert_eq!(p.rows[2].detail, "64%");
        for (row, dest) in p.rows.iter().zip([
            Page::Network,
            Page::Bluetooth,
            Page::Outputs,
            Page::Mixer,
            Page::Display,
        ]) {
            assert_eq!(row.choice, Some(Choice::Navigate(dest)));
            let page = dest.panel(&s, false);
            assert!(
                page.rows
                    .iter()
                    .any(|r| r.choice == Some(Choice::Navigate(Page::Home)))
            );
            if !dest.overview() {
                let source = menu_model::capture_with_settings(dest.source(), false, &s, false);
                assert!(page.rows[dest.header_len()..] == source.rows);
            }
        }
    }

    #[test]
    fn three_click_path_cannot_switch_a_device_before_explicit_selection() {
        let mut s = sample();
        let p = Page::Outputs.panel(&s, false);
        let actions = |p: &Panel| {
            p.rows
                .iter()
                .filter_map(|r| r.choice)
                .filter(|c| !matches!(c, Choice::Navigate(_)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            actions(&p),
            [Choice::Device {
                flow: Flow::Output,
                slot: 1
            }]
        );
        let receipt = sound::Binding::new(&s);
        s.output_devices.swap(0, 1);
        assert!(receipt.select(&s, Flow::Output, 1).is_none());
        s.output_devices[0].id = "a".into();
        let p = Page::Outputs.panel(&s, false);
        assert!(actions(&p).is_empty() && p.rows.iter().all(|r| !r.checked));
    }

    #[test]
    fn replacing_devices_or_sessions_never_retargets_the_keyboard() {
        for choice in [
            Choice::Device {
                flow: Flow::Output,
                slot: 0,
            },
            Choice::Level(menu_model::Rail::Session(4)),
            Choice::Level(menu_model::Rail::Brightness),
            Choice::Radio {
                panel: Hit::Bluetooth,
                on: false,
            },
        ] {
            let rows = [Row::new("Replacement", "", Some(choice))];
            assert_eq!(menu_model::next_focus(&rows, Some(choice), true), None);
            assert_eq!(menu_model::next_focus(&rows, Some(choice), false), Some(0));
        }
        let notice = Choice::Dismiss(0);
        let rows = [Row::new("Another notice", "", Some(notice))];
        assert_eq!(menu_model::next_focus(&rows, Some(notice), false), None);
    }
    #[test]
    fn mic_label_requires_activity_and_one_unambiguous_observed_default() {
        let mut s = sample();
        assert!(mic_output(&s).is_none());
        s.privacy.microphone = true;
        assert_eq!(mic_output(&s).as_deref(), Some("Speakers"));
        s.output_devices[1].active = true;
        assert!(mic_output(&s).is_none());
        s.output_devices[1].active = false;
        s.output_devices[0].name = " \n".into();
        assert!(mic_output(&s).is_none());
        s.output_devices[0].name = "Speakers".into();
        s.audio = None;
        assert!(mic_output(&s).is_none());
    }

    #[test]
    fn missing_devices_and_unverified_readings_keep_navigation_not_fake_values() {
        let s = Status {
            brightness: Some(0),
            ..Default::default()
        };
        let p = Page::Home.panel(&s, false);
        assert_eq!(p.rows[0].detail, "Offline");
        assert_eq!(p.rows[1].detail, "Unavailable");
        assert!(p.rows[2..].iter().all(|r| r.detail.is_empty()));
        assert!(
            Page::Outputs
                .panel(&s, false)
                .rows
                .iter()
                .any(|r| r.label == "No playback devices available" && r.choice.is_none())
        );
        let s = Status {
            brightness_generation: 1,
            ..s
        };
        assert_eq!(
            Page::Home.panel(&s, false).rows.last().unwrap().detail,
            "0%"
        );
    }
}
