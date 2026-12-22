//! Control Center Home offers stable semantic controls and verified hardware
//! receipts. Details retain their established navigation and interaction.
use super::{
    Hit,
    menu_model::{self, Choice, Panel, Rail, Row},
    sound,
};
use crate::status::Status;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Home,
    Outputs,
    Mixer,
    Tools,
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
            Self::Home | Self::Tools => Hit::Controls,
            Self::Outputs | Self::Mixer => Hit::Sound,
            Self::Network => Hit::Network,
            Self::Bluetooth => Hit::Bluetooth,
            Self::Display => Hit::Display,
        }
    }

    /// All entry points use the same pages. Returning Home never creates a
    /// second popup or changes the native anchor.
    pub(super) fn from_hit(hit: Hit) -> Option<Self> {
        match hit {
            Hit::Controls => Some(Self::Home),
            Hit::Sound => Some(Self::Outputs),
            Hit::Network => Some(Self::Network),
            Hit::Bluetooth => Some(Self::Bluetooth),
            Hit::Display => Some(Self::Display),
            _ => None,
        }
    }

    pub(super) fn header_len(self) -> usize {
        usize::from(self != Self::Home)
    }

    pub(super) fn panel(self, machine: &Status, dock_auto_hide: bool) -> Panel {
        let mut detail = match self {
            Self::Home => return home_panel(machine, dock_auto_hide, &HomeMedia::default()),
            Self::Tools => Panel {
                title: "More controls",
                badge: "",
                rows: [
                    ("Screen snip", QuickAction::Snip),
                    ("Calculator", QuickAction::Calculator),
                    ("Clock and timers", QuickAction::Clock),
                    ("Night light settings", QuickAction::NightLight),
                ].into_iter().map(|(label, action)| Row::new(label, "", Some(Choice::Quick(action)))).collect(),
            },
            Self::Outputs => {
                let mut p = sound::output_panel(machine);
                p.rows.push(Row { separator: true, ..route("Mixer and microphone", "", Self::Mixer) });
                p
            }
            Self::Mixer => {
                let mut p = sound::mixer_panel(machine);
                p.rows.push(Row::new("Microphone privacy", "", Some(Choice::Quick(QuickAction::MicrophonePrivacy))));
                p.rows.push(Row { separator: true, ..route("Playback devices", "", Self::Outputs) });
                p
            }
            Self::Display => {
                let mut p = menu_model::capture_with_settings(self.source(), false, machine, dock_auto_hide);
                p.rows.push(Row::new("Advanced display", "", Some(Choice::Quick(QuickAction::AdvancedDisplay))));
                p.rows.push(Row::new("Night light", "", Some(Choice::Quick(QuickAction::NightLight))));
                p.rows.push(Row::heading(if machine.battery.is_some() { "Power & battery" } else { "Power" }));
                if let Some(b) = machine.battery {
                    p.rows.push(Row::new("Battery", format!("{}% · {}", b.percent.min(100),
                        if b.charging { "Plugged in" } else { "On battery" }), None));
                }
                p.rows.push(Row::new("Power settings", "", Some(Choice::Quick(QuickAction::Power))));
                p
            }
            _ => menu_model::capture_with_settings(self.source(), false, machine, dock_auto_hide),
        };
        detail.rows.insert(0, route("Controls", "", Self::Home));
        detail
    }
}


/// Stable Home row identity. Disabled controls retain their slot, and the
/// renderer never infers a command from the current list length or label.
#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub(super) enum HomeRow {
    WifiToggle, Wifi, BluetoothToggle, Bluetooth,
    Previous, PlayPause, Next, VolumeMute, Volume, Outputs,
    Brightness, Display, Focus, Mic, Mixer, Cast, TaskView, Dock, Settings, Tools,
}

impl HomeRow {
    pub(super) fn index(self) -> usize { self as usize }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MediaButton { Previous, PlayPause, Next }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuickAction { Focus, Cast, NightLight, TaskView, Settings, VolumeMixer, Power, AvailableNetworks, MicrophonePrivacy, AdvancedDisplay, Calculator, Clock, Snip }

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct HomeMedia {
    pub key: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub allowed: [bool;3],
}
impl HomeMedia {
    fn active(&self) -> bool { !self.key.is_empty() }
}

/// Use one coalesced, warm worker. Windows SMTC/thumbnail calls can block;
/// never run them on the AppBar's heartbeat or the GPUI render thread.
#[cfg(not(test))]
pub(super) fn media() -> HomeMedia {
    use std::sync::{Mutex, OnceLock, mpsc};
    use std::time::{Duration, Instant};
    #[derive(Default)]
    struct Cache {
        requested: Option<Instant>,
        sample: Option<(Instant, HomeMedia)>,
    }
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    static WORKER: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new().name("nex-center-media".into()).spawn(move || {
            crate::media::ensure_com();
            while rx.recv().is_ok() {
                let value = crate::media::control_center_snapshot().map(|snapshot| HomeMedia {
                    key:snapshot.key,
                    title:if snapshot.title.trim().is_empty(){"Unknown track".into()}else{menu_model::shown(&snapshot.title)},
                    artist:menu_model::shown(&snapshot.artist),
                    playing:snapshot.playing,allowed:snapshot.allowed,
                }).unwrap_or_default();
                if let Ok(mut state) = cache.lock() { state.sample = Some((Instant::now(), value)); }
            }
        }).ok().map(|_| tx)
    });
    let Ok(mut state) = cache.lock() else { return HomeMedia::default() };
    let now = Instant::now();
    if state.requested.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1)) {
        state.requested = Some(now);
        if let Some(tx) = worker { let _ = tx.try_send(()); }
    }
    state.sample.as_ref().filter(|(t, _)| now.saturating_duration_since(*t) < Duration::from_secs(4))
        .map(|(_, m)| m.clone()).unwrap_or_default()
}
#[cfg(test)]
pub(super) fn media() -> HomeMedia { HomeMedia::default() }

pub(super) fn home_panel(machine: &Status, dock_auto_hide: bool, media: &HomeMedia) -> Panel {
    use crate::audio_mixer::intent::Change;
    let radio = |hit, label: &str| {
        let r = menu_model::unique_radio(machine, hit);
        let detail = match r {
            Some(r) if machine.radio_change_failed(r) => "Change failed",
            Some(r) if !r.on => "Off",
            Some(_) if hit == Hit::Network && machine.networks.iter().any(|a| a.kind == "wifi" && (a.connected || a.link_up || a.ssid.as_ref().is_some_and(|s| !s.is_empty()))) => "Connected",
            Some(_) => "On",
            None => "Unavailable",
        };
        let mut toggle = Row::new(label, detail, r.map(|r| Choice::Radio { panel: hit, on: !r.on }));
        toggle.checked = r.is_some_and(|r| r.on);
        let summary = if hit == Hit::Network && r.is_some_and(|r| r.on && !machine.radio_change_failed(r)) {
            machine.networks.iter().filter(|a| a.kind == "wifi" && (a.connected || a.link_up))
                .filter_map(|a| a.ssid.as_deref()).map(menu_model::shown)
                .find(|s| !s.trim().is_empty()).unwrap_or_else(|| detail.into())
        } else { detail.into() };
        (toggle, route(label, summary, if hit == Hit::Network { Page::Network } else { Page::Bluetooth }))
    };
    let (wifi_toggle, wifi) = radio(Hit::Network, "Wi-Fi");
    let (bt_toggle, bt) = radio(Hit::Bluetooth, "Bluetooth");
    let media_button = |name, action:MediaButton| {
        let i=match action { MediaButton::Previous=>0,MediaButton::PlayPause=>1,MediaButton::Next=>2 };
        Row::new(name,"",(media.active() && media.allowed[i]).then_some(Choice::Media(action)))
    };
    let mut play = media_button(if media.playing { "Pause" } else { "Play" }, MediaButton::PlayPause);
    play.detail = if media.playing { "Playing" } else if media.active() { "Paused" } else { "Not playing" }.into();
    play.meta = media.active().then(|| if media.artist.is_empty() { media.title.clone() } else {
        format!("{} · {}", media.title, media.artist)
    });
    let binding = sound::Binding::new(machine);
    let output = machine.audio.filter(|a| binding.change(machine, Rail::Output, Change::Level(a.percent.min(100))).is_some());
    let input = machine.microphone.filter(|a| binding.change(machine, Rail::Input, Change::Mute { was: a.muted }).is_some());
    let mute = |rail, value: Option<crate::status::Audio>, label: &str| {
        let mut row = Row::new(label, value.map_or("Unavailable", |a| if a.muted { "Muted" } else { "On" }),
            value.map(|a| Choice::AudioMute { rail, was: a.muted }));
        row.checked = value.is_some_and(|a| a.muted);
        row
    };
    let mut volume = Row::new("Sound", if output.is_some() { "" } else { "Unavailable" },
        output.map(|_| Choice::Level(Rail::Output)));
    volume.level = output.map(|a| a.percent.min(100));
    let mut outputs = route("Output", sound::default_name(&machine.output_devices).unwrap_or_else(|| "No default output".into()), Page::Outputs);
    outputs.meta = sound::default_name(&machine.output_devices);
    let brightness = machine.brightness.filter(|_| machine.brightness_generation != 0);
    let mut display_level = Row::new("Brightness", if brightness.is_some() { "" } else { "Unavailable" },
        brightness.map(|_| Choice::Level(Rail::Brightness)));
    display_level.level = brightness.map(|n| n.min(100));
    let shortcut = |label, action| Row::new(label, "Open", Some(Choice::Quick(action)));
    let mut dock = Row::new("Dock auto-hide", if dock_auto_hide { "On" } else { "Off" },
        Some(Choice::DockAutoHide(!dock_auto_hide)));
    dock.checked = dock_auto_hide;
    let mut rows = vec![
        wifi_toggle, wifi, bt_toggle, bt,
        media_button("Previous track", MediaButton::Previous), play, media_button("Next track", MediaButton::Next),
        mute(Rail::Output, output, if output.is_some_and(|a|a.muted){"Unmute sound"}else{"Mute sound"}), volume, outputs,
        display_level, route("Display settings", "", Page::Display),
        shortcut("Focus settings", QuickAction::Focus),
        mute(Rail::Input, input, "Microphone"), route("Mixer", "", Page::Mixer),
        shortcut("Cast", QuickAction::Cast), shortcut("Task View", QuickAction::TaskView),
        dock, shortcut("Nex settings", QuickAction::Settings),
        route("More controls", "", Page::Tools),
    ];
    // Small-monitor fallback is an ordinary accessible scrolling list.
    for i in [HomeRow::Previous, HomeRow::VolumeMute, HomeRow::Brightness, HomeRow::Focus] {
        rows[i.index()].separator = true;
    }
    debug_assert_eq!(rows.len(), HomeRow::Tools.index() + 1);
    Panel { title: "Controls", badge: "", rows }
}


/// Invoke documented Windows shortcuts only from a validated explicit tile
/// click, after the popup has relinquished focus. Never release a modifier
/// that the user actually holds; the equivalent settings route is a fallback.
pub(super) fn open_shell_shortcut(key: u16, fallback: &'static str, what: &'static str) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VK_LWIN, VK_RWIN, VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    let held = |key:u16| unsafe { GetAsyncKeyState(i32::from(key)) as u16 & 0x8000 != 0 };
    let input = |key, up| {
        let mut event:INPUT=unsafe{std::mem::zeroed()};
        event.r#type=INPUT_KEYBOARD;
        event.Anonymous.ki=KEYBDINPUT{wVk:key,wScan:0,dwFlags:if up{KEYEVENTF_KEYUP}else{0},time:0,dwExtraInfo:0};
        event
    };
    if [VK_LWIN,VK_RWIN,VK_CONTROL,VK_MENU,VK_SHIFT,key].into_iter().any(held) {
        super::super::open_system_settings(fallback,what);
        return;
    }
    let events=[input(VK_LWIN,false),input(key,false),input(key,true),input(VK_LWIN,true)];
    let sent=unsafe{SendInput(events.len() as u32,events.as_ptr(),std::mem::size_of::<INPUT>() as i32)};
    if sent != events.len() as u32 {
        // Never leave a partial injected chord holding a key.
        if sent>0 {
            let release=[input(key,true),input(VK_LWIN,true)];
            unsafe{SendInput(release.len() as u32,release.as_ptr(),std::mem::size_of::<INPUT>() as i32); }
        }
        super::super::open_system_settings(fallback,what);
    }
}

pub(super) const HOME_WIDTH: i32 = 308;
pub(super) const HOME_HEIGHT: i32 = 416;
pub(super) const TILE_COUNT: usize = 13;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tile {
    pub x: u32, pub y: u32, pub w: u32, pub h: u32, pub radius: u16,
}
impl Tile {
    pub(super) fn bounds(self) -> crate::overlay::gpui_host::owned_geometry::Rect {
        crate::overlay::gpui_host::owned_geometry::Rect {
            left: self.x as i32, top: self.y as i32, width: self.w as i32, height: self.h as i32,
        }
    }
}

impl Page {
    pub(super) fn origin(self) -> Option<usize> {
        Some(match self {
            Self::Home => return None,
            Self::Network => 0,
            Self::Bluetooth => 1,
            Self::Outputs => 3,
            Self::Display => 4,
            Self::Mixer => 7,
            Self::Tools => 12,
        })
    }
}

/// Physical slots shared by input, GPUI, Acrylic and optical Glass.
/// Radios and media, two rails, Focus and six utilities, More controls.
/// On a short/narrow monitor, use the complete scrollable detail-style list.
pub(super) fn home_tiles(w: i32, h: i32, dpi: u32) -> Option<[Tile; TILE_COUNT]> {
    if dpi == 0 || w <= 0 || h <= 0 { return None; }
    let px = |dip: u32| (u64::from(dip) * u64::from(dpi) + 48) / 96;
    let px = |dip| px(dip) as u32;
    let (w,h) = (w as u32,h as u32);
    if w < px(304) || h < px(356) { return None; }
    let (r, slider, circle, footer, gap) = if h >= px(408) {
        (54, 56, 58, 32, 6)
    } else { (50, 50, 48, 28, 3) };
    let (pad,gap,r,slider,circle) = (px(8),px(gap),px(r),px(slider),px(circle));
    let height = 2*r + 2*slider + 2*circle + 6*gap + px(footer);
    if height > h { return None; }
    let y = (h-height)/2;
    let inner = w-2*pad;
    let left = (inner-gap)/2;
    let right = inner-left-gap;
    let tile = |x,y,w,h,radius| Tile { x,y,w,h,radius };
    let top = 2*r+gap;
    let sound_y = y+top+gap;
    let display_y = sound_y+slider+gap;
    let utilities_y = display_y+slider+gap;
    let mut tiles = [tile(0,0,0,0,0); TILE_COUNT];
    tiles[0]=tile(pad,y,left,r,32);
    tiles[1]=tile(pad,y+r+gap,left,r,32);
    tiles[2]=tile(pad+left+gap,y,right,top,24);
    tiles[3]=tile(pad,sound_y,inner,slider,24);
    tiles[4]=tile(pad,display_y,inner,slider,24);
    if inner < 4*circle+3*gap { return None; }
    // Derive each column independently to avoid cumulative rounding.
    let column = |col: u32| pad + col * (inner-circle) / 3;
    tiles[5] = tile(pad, utilities_y, column(1) + circle - pad, circle, 32);
    for i in 0..6 {
        let col = (i as u32 + 2) % 4;
        let row = (i as u32 + 2) / 4;
        tiles[6+i] = tile(column(col), utilities_y + row*(circle+gap), circle,circle,64);
    }
    tiles[12] = tile((w-px(144))/2, utilities_y+2*(circle+gap), px(144), px(footer), 20);
    Some(tiles)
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
    fn strip_shortcuts_enter_the_same_control_center_pages() {
        for (hit, expected) in [
            (Hit::Controls, Page::Home), (Hit::Sound, Page::Outputs),
            (Hit::Network, Page::Network), (Hit::Bluetooth, Page::Bluetooth),
            (Hit::Display, Page::Display),
        ] {
            assert_eq!(Page::from_hit(hit), Some(expected));
            assert_eq!(expected.source(), hit);
        }
        for hit in [Hit::Menu, Hit::Clock, Hit::Search, Hit::PrivacyMic, Hit::PrivacyCamera] {
            assert_eq!(Page::from_hit(hit), None);
        }
    }
    #[test]
    fn home_has_stable_slots_and_details_have_back_routes() {
        let s = sample();
        let p = Page::Home.panel(&s, false);
        assert_eq!(p.rows.len(), HomeRow::Tools.index()+1);
        assert_eq!(p.rows[HomeRow::Volume.index()].level, Some(64));
        assert_eq!(p.rows[HomeRow::Volume.index()].choice, Some(Choice::Level(Rail::Output)));
        assert_eq!(p.rows[HomeRow::Outputs.index()].meta.as_deref(), Some("Speakers"));
        for (row, dest) in [(HomeRow::Wifi,Page::Network), (HomeRow::Bluetooth,Page::Bluetooth),
            (HomeRow::Tools,Page::Tools), (HomeRow::Outputs,Page::Outputs), (HomeRow::Mixer,Page::Mixer), (HomeRow::Display,Page::Display)] {
            assert_eq!(p.rows[row.index()].choice, Some(Choice::Navigate(dest)));
            let page = dest.panel(&s, false);
            assert!(page.rows.iter().any(|r| r.choice == Some(Choice::Navigate(Page::Home))));
            assert_eq!(page.rows[0].choice, Some(Choice::Navigate(Page::Home)));
            assert_eq!(dest.header_len(), 1);
            assert!(page.rows[1..].iter().any(|r| r.choice.is_some()));
        }
    }

    #[test]
    fn unsupported_media_buttons_stay_visible_without_an_action() {
        let media=HomeMedia{key:"fixture".into(),title:"Track".into(),artist:"Artist".into(),
            playing:true,allowed:[false,true,false]};
        let p=home_panel(&sample(),false,&media);
        assert_eq!(p.rows[HomeRow::Previous.index()].choice,None);
        assert_eq!(p.rows[HomeRow::PlayPause.index()].choice,Some(Choice::Media(MediaButton::PlayPause)));
        assert_eq!(p.rows[HomeRow::Next.index()].choice,None);
        assert_eq!(p.rows[HomeRow::PlayPause.index()].detail,"Playing");
    }

    #[test]
    fn three_click_path_cannot_switch_a_device_before_explicit_selection() {
        let mut s = sample();
        let p = Page::Outputs.panel(&s, false);
        let actions = |p: &Panel| {
            p.rows
                .iter()
                .filter_map(|r| r.choice)
                .filter(|c| matches!(c, Choice::Device { .. }))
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
        assert_eq!(p.rows.len(), HomeRow::Tools.index()+1);
        for row in [HomeRow::WifiToggle, HomeRow::BluetoothToggle, HomeRow::Volume,
            HomeRow::Brightness, HomeRow::Mic, HomeRow::PlayPause] {
            assert_eq!(p.rows[row.index()].choice, None);
        }
        assert_eq!(p.rows[HomeRow::Brightness.index()].detail, "Unavailable");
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
            Page::Home.panel(&s, false).rows[HomeRow::Brightness.index()].level,
            Some(0)
        );
    }
}
