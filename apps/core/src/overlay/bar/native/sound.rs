//! IDs and route receipts live on the host. Duplicate labels are fine; missing,
//! duplicate or replaced device/session IDs never acquire a control by index.
use super::{
    Hit,
    menu_model::{Choice, Panel, Rail, Row, shown},
};
use crate::{
    audio_mixer::{
        AudioDevice,
        checked::{Action, Flow},
        intent::Change,
    },
    status::Status,
};
use std::collections::HashSet;
const MAX: usize = 24;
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
        .take(MAX)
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

/// A Windows default endpoint, not necessarily the device a particular app uses.
pub(super) fn default_name(list: &[AudioDevice]) -> Option<String> {
    let name = shown(active(list)?.name.trim());
    (!name.is_empty()).then_some(name)
}
#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::overlay) struct Binding {
    render: Option<String>,
    capture: Option<String>,
    outs: Vec<Option<String>>,
    ins: Vec<Option<String>>,
    sessions: Vec<Option<String>>,
}
impl Binding {
    pub(in crate::overlay) fn new(s: &Status) -> Self {
        Self {
            render: active(&s.output_devices).map(|d| d.id.clone()),
            capture: active(&s.input_devices).map(|d| d.id.clone()),
            outs: ids(s.output_devices.iter().map(|d| d.id.as_str())),
            ins: ids(s.input_devices.iter().map(|d| d.id.as_str())),
            sessions: ids(s.app_volumes.iter().map(|a| a.id.as_str())),
        }
    }
    pub(in crate::overlay) fn has_default(&self, flow: Flow) -> bool {
        match flow {
            Flow::Input => self.capture.is_some(),
            Flow::Output => self.render.is_some(),
        }
    }

    fn selected(&self, flow: Flow) -> Option<String> {
        match flow {
            Flow::Input => self.capture.clone(),
            Flow::Output => self.render.clone(),
        }
    }
    pub(in crate::overlay) fn change(&self, s: &Status, rail: Rail, change: Change) -> Option<Action> {
        let current = Self::new(s);
        if current != *self {
            return None;
        }
        let check = |actual: bool| {
            matches!(change,Change::Level(n) if n<=100)
                || matches!(change,Change::Mute{was} if was==actual)
        };
        match rail {
            Rail::Output | Rail::Input => {
                let flow = if rail == Rail::Output {
                    Flow::Output
                } else {
                    Flow::Input
                };
                let a = if rail == Rail::Output {
                    s.audio?
                } else {
                    s.microphone?
                };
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
    pub(in crate::overlay) fn select(&self, s: &Status, flow: Flow, i: u8) -> Option<Action> {
        if *self != Self::new(s) {
            return None;
        }
        let previous = self.selected(flow)?;
        let requested = match flow {
            Flow::Output => &self.outs,
            Flow::Input => &self.ins,
        }
        .get(usize::from(i))?
        .clone()?;
        (previous != requested).then_some(Action::Select {
            flow,
            previous,
            requested,
        })
    }
}
fn levels(rows: &mut Vec<Row>, rail: Rail, name: &str, percent: u8, muted: bool) {
    let label = shown(name);
    rows.push(Row {
        level: Some(percent.min(100)),
        ..Row::new(label.clone(), "", Some(Choice::Level(rail)))
    });
    let target = match rail {
        Rail::Output => "output",
        Rail::Input => "microphone",
        _ => &label,
    };
    rows.push(Row::new(
        format!("{} {target}", if muted { "Unmute" } else { "Mute" }),
        if muted { "Muted" } else { "" },
        Some(Choice::AudioMute { rail, was: muted }),
    ));
}
fn device_rows(
    rows: &mut Vec<Row>,
    devices: &[AudioDevice],
    flow: Flow,
    has_default: bool,
    bindings: &[Option<String>],
) {
    for (i, d) in devices.iter().take(MAX).enumerate() {
        let can_select = !d.active && has_default && bindings.get(i).is_some_and(Option::is_some);
        rows.push(Row {
            checked: has_default && d.active,
            ..Row::new(
                shown(&d.name),
                if has_default && d.active {
                    "Default"
                } else {
                    ""
                },
                can_select.then_some(Choice::Device {
                    flow,
                    slot: i as u8,
                }),
            )
        });
    }
    if devices.len() > MAX {
        rows.push(Row::new(
            format!("{} more devices in Sound settings", devices.len() - MAX),
            "",
            None,
        ));
    }
}

fn endpoint_rows(rows: &mut Vec<Row>, s: &Status, b: &Binding, flow: Flow) {
    let (rail, capability, devices, bindings, level_label, heading, empty) = match flow {
        Flow::Output => (Rail::Output, s.audio, &s.output_devices, &b.outs, "Output volume", "Playback devices", "No playback devices available"),
        Flow::Input => (Rail::Input, s.microphone, &s.input_devices, &b.ins, "Input volume", "Microphone", "No input devices available"),
    };
    let has_default = b.selected(flow).is_some();
    if let Some(a) = capability.filter(|_| has_default) {
        levels(rows, rail, level_label, a.percent, a.muted);
    } else {
        rows.push(Row::new(level_label, "Unavailable", None));
    }
    rows.push(Row::heading(heading));
    if devices.is_empty() {
        rows.push(Row::new(empty, "", None));
    } else {
        device_rows(rows, devices, flow, has_default, bindings);
    }
}

pub(super) fn output_panel(s: &Status) -> Panel {
    let mut rows = Vec::new();
    endpoint_rows(&mut rows, s, &Binding::new(s), Flow::Output);
    rows.push(Row { separator: true, ..Row::new("Sound settings", "", Some(Choice::Windows(Hit::Sound))) });
    Panel { title: "Sound", badge: "", rows }
}

pub(super) fn mixer_panel(s: &Status) -> Panel {
    let b = Binding::new(s);
    let mut rows = Vec::new();
    endpoint_rows(&mut rows, s, &b, Flow::Input);
    if let Some(index) = rows.iter().position(|r| r.heading) {
        rows.rotate_left(index);
    }
    rows.push(Row::heading("App volume"));
    if s.app_volumes.is_empty() {
        rows.push(Row::new("No active app sessions", "", None));
    }
    for (i, a) in s.app_volumes.iter().take(MAX).enumerate() {
        if b.render.is_some() && b.sessions.get(i).is_some_and(Option::is_some) {
            levels(&mut rows, Rail::Session(i as u8), &a.name, a.percent, a.muted);
        } else {
            rows.push(Row::new(shown(&a.name), "Unavailable", None));
        }
    }
    if s.app_volumes.len() > MAX {
        rows.push(Row::new(format!("{} more sessions in Windows Volume Mixer", s.app_volumes.len()-MAX), "", None));
    }
    rows.push(Row { separator: true, ..Row::new("Windows Volume Mixer", "", Some(Choice::Quick(super::center::QuickAction::VolumeMixer))) });
    Panel { title: "Mixer", badge: "", rows }
}

pub(super) fn panel(s: &Status) -> Panel {
    let b = Binding::new(s);
    let mut rows = Vec::new();
    for (flow, rail, title, capability, devices, bindings) in [
        (
            Flow::Output,
            Rail::Output,
            "Output",
            s.audio,
            &s.output_devices,
            &b.outs,
        ),
        (
            Flow::Input,
            Rail::Input,
            "Microphone",
            s.microphone,
            &s.input_devices,
            &b.ins,
        ),
    ] {
        rows.push(Row::heading(title));
        if let Some(a) = capability.filter(|_| b.selected(flow).is_some()) {
            levels(
                &mut rows,
                rail,
                if flow == Flow::Input {
                    "Microphone level"
                } else {
                    "Master volume"
                },
                a.percent,
                a.muted,
            );
        } else {
            rows.push(Row::new("Level control unavailable", "", None));
        }
        device_rows(
            &mut rows,
            devices,
            flow,
            b.selected(flow).is_some(),
            bindings,
        );
    }
    rows.push(Row::heading("App mixer"));
    if s.app_volumes.is_empty() {
        rows.push(Row::new("No active app sessions", "", None));
    }
    for (i, a) in s.app_volumes.iter().take(MAX).enumerate() {
        if b.render.is_some() && b.sessions.get(i).is_some_and(Option::is_some) {
            levels(
                &mut rows,
                Rail::Session(i as u8),
                &a.name,
                a.percent,
                a.muted,
            );
        } else {
            rows.push(Row::new(shown(&a.name), "Unavailable", None));
        }
    }
    if s.app_volumes.len() > MAX {
        rows.push(Row::new(
            format!(
                "{} more sessions in Sound settings",
                s.app_volumes.len() - MAX
            ),
            "",
            None,
        ));
    }
    rows.push(Row {
        separator: true,
        ..Row::new("Open sound settings", "", Some(Choice::Windows(Hit::Sound)))
    });
    Panel {
        title: "Sound",
        badge: "",
        rows,
    }
}
#[cfg(test)]
mod gpui_sound_route_tests {
    use super::*;
    use crate::{audio_mixer::AppVolume, status::Audio};
    fn device(id: &str, active: bool) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            name: "Headset".into(),
            active,
        }
    }
    fn source() -> Status {
        Status {
            audio: Some(Audio {
                percent: 33,
                muted: true,
            }),
            output_devices: vec![device("out1", true), device("out2", false)],
            app_volumes: vec![
                AppVolume {
                    id: "session-a".into(),
                    name: "Fixture".into(),
                    percent: 10,
                    muted: true,
                },
                AppVolume {
                    id: "session-b".into(),
                    name: "Fixture".into(),
                    percent: 20,
                    muted: false,
                },
            ],
            ..Default::default()
        }
    }
    #[test]
    fn swapped_default_reordered_sessions_or_duplicate_ids_refuse_old_controls() {
        let s = source();
        let b = Binding::new(&s);
        assert!(
            matches!(b.change(&s,Rail::Session(1),Change::Level(40)),Some(Action::Session{ref id,..}) if id=="session-b")
        );
        assert!(
            matches!(b.select(&s,Flow::Output,1),Some(Action::Select{ref requested,..}) if requested=="out2")
        );
        let mut other = s.clone();
        other.output_devices.swap(0, 1);
        assert!(b.select(&other, Flow::Output, 1).is_none());
        let mut other = s.clone();
        other.app_volumes.swap(0, 1);
        assert!(
            b.change(&other, Rail::Session(1), Change::Level(40))
                .is_none()
        );
        let mut other = s;
        other.app_volumes[1].id = "session-a".into();
        assert!(
            Binding::new(&other)
                .change(&other, Rail::Session(0), Change::Level(40))
                .is_none()
        );
    }
    #[test]
    fn missing_hardware_is_not_fake_zero_and_mute_is_explicit() {
        let p = panel(&Status::default());
        assert!(p.rows.iter().all(|r| r.level.is_none()));
        assert!(
            p.rows
                .iter()
                .any(|r| r.choice == Some(Choice::Windows(Hit::Sound)))
        );
        let s = source();
        let b = Binding::new(&s);
        let rendered = panel(&s);
        assert!(rendered.rows.iter().any(|r| r.choice
            == Some(Choice::AudioMute {
                rail: Rail::Output,
                was: true
            })));
        assert!(
            b.change(&s, Rail::Output, Change::Mute { was: false })
                .is_none()
        );
        assert!(
            b.change(&s, Rail::Output, Change::Mute { was: true })
                .is_some()
        );
        assert!(!format!("{rendered:?}").contains("session-a"));
    }
    #[test]
    fn sound_and_mixer_offer_only_their_own_routes() {
        let mut s = source();
        s.input_devices = vec![device("mic1", true), device("mic2", false)];
        s.microphone = Some(Audio { percent: 40, muted: false });
        let output = output_panel(&s);
        let mixer = mixer_panel(&s);
        let has = |p: &Panel, c: Choice| p.rows.iter().any(|r| r.choice == Some(c));
        assert!(has(&output, Choice::Level(Rail::Output)));
        assert!(has(&output, Choice::Device { flow: Flow::Output, slot: 1 }));
        assert!(!has(&output, Choice::Level(Rail::Input)));
        assert!(!has(&output, Choice::Level(Rail::Session(0))));
        assert!(has(&mixer, Choice::Level(Rail::Input)));
        assert!(has(&mixer, Choice::Device { flow: Flow::Input, slot: 1 }));
        assert!(has(&mixer, Choice::Level(Rail::Session(0))));
        assert!(!has(&mixer, Choice::Level(Rail::Output)));
        assert!(has(&mixer, Choice::Quick(super::super::center::QuickAction::VolumeMixer)));
        let absent = Status::default();
        for page in [output_panel(&absent), mixer_panel(&absent)] {
            assert!(page.rows.iter().all(|r| r.level.is_none()));
        }
    }

}
