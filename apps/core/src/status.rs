//! The machine's own state, as far as the strip shows it.
//!
//! Small on purpose: what the bar can honestly show without asking a background
//! process to remember it. A battery percentage is a syscall, a network is a
//! syscall, and both are cheap enough to read on the frame they are pushed - so
//! there is no cached copy here to go stale between a device being unplugged and
//! the strip noticing.
//!
//! Nothing in this module decides what a status *looks* like. It reports the
//! machine; the page turns that into ink, the same division the palette uses.

/// The battery, when the machine has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Battery {
    /// 0-100 as Windows reports it.
    pub percent: u8,
    /// On mains power, so the strip can tell "charging" from "on battery".
    pub charging: bool,
}

/// One adapter that is up, as the network panel lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NetworkAdapter {
    pub name: String,
    /// "wifi", "ethernet" or "other" - what the icon in the list is drawn from.
    pub kind: &'static str,
}

/// Read a NUL-terminated UTF-16 string the API handed us.
///
/// Bounded at 1024 units: a malformed or unterminated pointer would otherwise walk
/// off the allocation, and a name longer than this is not a name anyone reads.
#[cfg(windows)]
unsafe fn wide_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: the caller guarantees `ptr` is a NUL-terminated UTF-16 string; the
    // bound is what keeps a missing terminator from becoming a page fault.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
        if len >= 1024 {
            break;
        }
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// The adapters that are up.
///
/// `GetAdaptersAddresses` rather than a registry scan: it reports the operational
/// state and the link type together, which is the whole difference between "this
/// machine has a Wi-Fi adapter" and "this machine is on Wi-Fi". Nothing here
/// decides what the list looks like - the page does.
#[cfg(windows)]
fn networks() -> Vec<NetworkAdapter> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
        IP_ADAPTER_ADDRESSES_LH,
    };
    // `IfOperStatusUp` belongs to Ndis, not IpHelper, and `IP_ADAPTER_ADDRESSES_LH`
    // only exists when both the Ndis and WinSock features are on - hence the two
    // extra features in Cargo.toml. Importing the constant from IpHelper would have
    // looked reasonable and not compiled.
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;

    /// IPv4 and IPv6 in one list. Two passes would list one adapter twice.
    const AF_UNSPEC: u32 = 0;
    /// What the API answers when the buffer was too small.
    const ERROR_BUFFER_OVERFLOW: u32 = 111;

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;

    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u8> = vec![0; size as usize];
    // Two passes, as documented: the first reports the size the list needs, the
    // second fills it. One guessed buffer silently truncates the list on a machine
    // with more adapters than the guess.
    let mut filled = false;
    for _ in 0..2 {
        // SAFETY: `buffer` is owned here and is `size` bytes; the API writes at most
        // that many and reports the size it needs.
        let result = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC,
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if result == 0 {
            filled = true;
            break;
        }
        if result != ERROR_BUFFER_OVERFLOW {
            return Vec::new();
        }
        buffer = vec![0; size as usize];
    }
    if !filled {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut node = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: the list lives in `buffer` for the whole walk and is NULL-terminated.
    while let Some(adapter) = unsafe { node.as_ref() } {
        node = adapter.Next;
        if adapter.OperStatus != IfOperStatusUp {
            continue;
        }
        let name = unsafe { wide_string(adapter.FriendlyName) };
        if name.is_empty() {
            continue;
        }
        let kind = match adapter.IfType {
            IF_TYPE_IEEE80211 => "wifi",
            IF_TYPE_ETHERNET_CSMACD => "ethernet",
            _ => "other",
        };
        out.push(NetworkAdapter { name, kind });
    }
    out
}

#[cfg(not(windows))]
fn networks() -> Vec<NetworkAdapter> {
    Vec::new()
}

/// The devices the Bluetooth radio remembers, by name.
///
/// Remembered and authenticated, not scanning: `fIssueInquiry` is off, so this is
/// the list Windows already holds and not a discovery pass that would spin the radio
/// for seconds every ten seconds. A radio that is off reports nothing, and the panel
/// says so rather than showing an empty list as "no devices".
#[cfg(windows)]
fn bluetooth_devices() -> Vec<String> {
    use windows_sys::Win32::Devices::Bluetooth::{
        BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio,
        BluetoothFindNextDevice, BluetoothFindRadioClose,
    };
    use windows_sys::Win32::Foundation::CloseHandle;

    /// The panel is a glance, not a device manager.
    const MAX_DEVICES: usize = 8;

    let mut out = Vec::new();
    let radio_params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut radio: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
    // SAFETY: the params are sized as the API requires and `radio` is a live out
    // parameter. Every handle opened below is closed on this thread before return.
    let find = unsafe { BluetoothFindFirstRadio(&radio_params, &mut radio) };
    if find.is_null() {
        return out;
    }

    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: 1,
        fReturnRemembered: 1,
        fReturnConnected: 1,
        fReturnUnknown: 0,
        fIssueInquiry: 0,
        cTimeoutMultiplier: 0,
        hRadio: radio,
    };

    let mut found = unsafe { BluetoothFindFirstDevice(&search, &mut info) };
    if !found.is_null() {
        loop {
            let end = info.szName.iter().position(|unit| *unit == 0).unwrap_or(0);
            if end > 0 {
                out.push(String::from_utf16_lossy(&info.szName[..end]));
            }
            if out.len() >= MAX_DEVICES {
                break;
            }
            info = BLUETOOTH_DEVICE_INFO {
                dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                ..Default::default()
            };
            // SAFETY: `found` came from `BluetoothFindFirstDevice` and is closed below.
            if unsafe { BluetoothFindNextDevice(found, &mut info) } == 0 {
                break;
            }
        }
        unsafe { BluetoothFindDeviceClose(found) };
    }
    unsafe {
        BluetoothFindRadioClose(find);
        let _ = CloseHandle(radio);
    }
    out
}

#[cfg(not(windows))]
fn bluetooth_devices() -> Vec<String> {
    Vec::new()
}

/// The default output device's volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Audio {
    pub percent: u8,
    pub muted: bool,
}

/// One reading of the machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    /// `None` on a desktop: no battery is not the same as an empty one, and a
    /// strip that paints 0% on a machine with no battery is a strip that lies.
    pub battery: Option<Battery>,
    /// Whether the machine has a working route to the internet.
    pub network: bool,
    /// The adapters that are up, with the kind of link each one is.
    ///
    /// Up, not present: a disabled adapter and an unplugged cable are the same
    /// answer to "can this machine reach the network", and a list that showed every
    /// adapter would make the panel a device manager rather than a status.
    pub networks: Vec<NetworkAdapter>,
    /// Whether a Bluetooth radio is present and switched on.
    pub bluetooth: bool,
    /// Devices the radio remembers, by name. Empty when the radio is off.
    pub bluetooth_devices: Vec<String>,
    /// The default output device's level, when Core Audio answers.
    pub audio: Option<Audio>,
}

impl Status {
    /// What the page receives.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "battery": self.battery.map(|battery| serde_json::json!({
                "percent": battery.percent,
                "charging": battery.charging,
            })),
            "network": self.network,
            "networks": self.networks,
            "bluetooth": self.bluetooth,
            "bluetoothDevices": self.bluetooth_devices,
            // Absent rather than zero when there is no endpoint: the panel hides
            // its slider instead of offering a control that would do nothing.
            "audio": self.audio.map(|audio| serde_json::json!({
                "percent": audio.percent,
                "muted": audio.muted,
            })),
        })
    }
}

/// Read the machine now.
pub fn read() -> Status {
    Status {
        battery: battery(),
        network: network(),
        networks: networks(),
        bluetooth: bluetooth(),
        bluetooth_devices: bluetooth_devices(),
        audio: audio(),
    }
}

/// The battery, if this machine has one.
#[cfg(windows)]
fn battery() -> Option<Battery> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a live, correctly sized SYSTEM_POWER_STATUS.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    // 128 is BATTERY_FLAG_NO_BATTERY, and 255 is "unknown" for the percentage.
    // Both mean the same thing to a strip: do not draw a battery.
    if status.BatteryFlag == 128 || status.BatteryLifePercent == 255 {
        return None;
    }
    Some(Battery {
        percent: status.BatteryLifePercent.min(100),
        // 1 is "high" on AC, 8 is "charging"; AC status is the simpler question
        // and the one the page needs to draw a plug.
        charging: status.ACLineStatus == 1,
    })
}

#[cfg(not(windows))]
fn battery() -> Option<Battery> {
    None
}

/// Unknown, as opposed to 0%: a machine with no output endpoint.
const AUDIO_UNKNOWN: u8 = 255;

static AUDIO_PERCENT: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(AUDIO_UNKNOWN);
static AUDIO_MUTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static AUDIO_TX: std::sync::OnceLock<std::sync::mpsc::Sender<AudioCmd>> = std::sync::OnceLock::new();

enum AudioCmd {
    Set(u8),
    Mute(bool),
}

/// Start the volume reader, once per process.
///
/// Core Audio is initialized on *this* thread and nowhere else. The bar's thread is
/// WebView2's STA - calling `CoInitializeEx` there with the multimethod apartment
/// made WebView2 refuse to create its environment ("Cannot change thread mode after
/// it is set"), which cost the whole strip, not just the volume. So the reading
/// happens on a thread of its own and the results land in atomics the bar can read
/// without blocking, without COM, and without knowing any of this exists.
fn audio_thread() -> &'static std::sync::mpsc::Sender<AudioCmd> {
    AUDIO_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<AudioCmd>();
        let worker = std::thread::Builder::new()
            .name("nex-audio-status".into())
            .spawn(move || {
                use std::sync::atomic::Ordering;
                loop {
                    // Apply what the strip asked for before reading: a level pushed
                    // by the slider must not be overwritten by the reading taken
                    // before it landed.
                    while let Ok(command) = rx.try_recv() {
                        let _ = match command {
                            AudioCmd::Set(percent) => {
                                crate::media::set_volume(percent as f32 / 100.0)
                            }
                            AudioCmd::Mute(muted) => crate::media::set_muted(muted),
                        };
                    }
                    match crate::media::volume_state() {
                        Some((level, muted)) => {
                            AUDIO_PERCENT.store(
                                (level.clamp(0.0, 1.0) * 100.0).round() as u8,
                                Ordering::Relaxed,
                            );
                            AUDIO_MUTED.store(muted, Ordering::Relaxed);
                        }
                        // No endpoint: unknown, not zero. The panel hides its slider
                        // rather than offering a control that moves nothing.
                        None => AUDIO_PERCENT.store(AUDIO_UNKNOWN, Ordering::Relaxed),
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                }
            });
        if let Err(error) = worker {
            // A strip without a volume readout is worse than one with it, but not
            // worth failing the bar over.
            crate::logging::warn(&format!("[nex][status] audio thread: {error}"));
        }
        tx
    })
}

/// The default output device's volume, from the reader's last pass.
fn audio() -> Option<Audio> {
    use std::sync::atomic::Ordering;
    let _ = audio_thread();
    let percent = AUDIO_PERCENT.load(Ordering::Relaxed);
    if percent == AUDIO_UNKNOWN {
        return None;
    }
    Some(Audio {
        percent,
        muted: AUDIO_MUTED.load(Ordering::Relaxed),
    })
}

/// Set the default output device's level, 0-100.
pub fn set_volume(percent: u8) {
    let _ = audio_thread().send(AudioCmd::Set(percent));
}

/// Set the default output device's mute.
pub fn set_muted(muted: bool) {
    let _ = audio_thread().send(AudioCmd::Mute(muted));
}

/// Whether the machine has a route to the internet.
#[cfg(windows)]
fn network() -> bool {
    use windows_sys::Win32::Networking::WinInet::InternetGetConnectedState;

    let mut flags = 0u32;
    // SAFETY: `flags` is a live u32; the second argument is reserved and 0.
    unsafe { InternetGetConnectedState(&mut flags, 0) != 0 }
}

#[cfg(not(windows))]
fn network() -> bool {
    false
}

/// Whether a Bluetooth radio is on.
///
/// A radio that is present but switched off is the case that matters: the strip
/// should show it dimmed rather than absent, because "no Bluetooth" and
/// "Bluetooth turned off" are different answers to the same glance.
#[cfg(windows)]
fn bluetooth() -> bool {
    use windows_sys::Win32::Devices::Bluetooth::{
        BluetoothFindFirstRadio, BluetoothFindRadioClose, BLUETOOTH_FIND_RADIO_PARAMS,
    };

    let params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut radio: *mut core::ffi::c_void = core::ptr::null_mut();
    // SAFETY: `params` is sized as the API requires and `radio` is a live out
    // parameter; the handle is closed below on the same thread.
    let find = unsafe { BluetoothFindFirstRadio(&params, &mut radio) };
    if find.is_null() {
        return false;
    }
    // SAFETY: `find` came from `BluetoothFindFirstRadio` and is closed once.
    unsafe {
        let _ = BluetoothFindRadioClose(find);
    }
    if radio.is_null() {
        return false;
    }
    // SAFETY: the radio handle belongs to this find and is closed exactly once.
    unsafe {
        let _ = windows_sys::Win32::Foundation::CloseHandle(radio as _);
    }
    true
}

#[cfg(not(windows))]
fn bluetooth() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_reports_no_battery_as_null_not_zero() {
        let status = Status {
            battery: None,
            network: true,
            bluetooth: false,
            ..Default::default()
        };
        let json = status.json();
        // A desktop with no battery must not read as an empty one: the page draws
        // nothing, rather than 0%.
        assert!(json["battery"].is_null());
        assert_eq!(json["network"], serde_json::json!(true));
        assert_eq!(json["bluetooth"], serde_json::json!(false));
    }

    #[test]
    fn json_carries_the_adapters_and_devices_as_lists() {
        // The panels draw these as rows, so an adapter without a name is a row with
        // nothing in it, and the page has no way to tell that from a blank line.
        let status = Status {
            networks: vec![
                NetworkAdapter {
                    name: "Wi-Fi".to_string(),
                    kind: "wifi",
                },
                NetworkAdapter {
                    name: "Ethernet".to_string(),
                    kind: "ethernet",
                },
            ],
            bluetooth_devices: vec!["Surface Headphones".to_string()],
            ..Default::default()
        };
        let json = status.json();
        assert_eq!(json["networks"][0]["name"], serde_json::json!("Wi-Fi"));
        assert_eq!(json["networks"][0]["kind"], serde_json::json!("wifi"));
        assert_eq!(json["networks"][1]["kind"], serde_json::json!("ethernet"));
        assert_eq!(
            json["bluetoothDevices"][0],
            serde_json::json!("Surface Headphones")
        );
    }

    #[test]
    fn json_carries_the_battery_it_has() {
        let status = Status {
            battery: Some(Battery {
                percent: 82,
                charging: true,
            }),
            network: false,
            bluetooth: true,
            ..Default::default()
        };
        let json = status.json();
        assert_eq!(json["battery"]["percent"], serde_json::json!(82));
        assert_eq!(json["battery"]["charging"], serde_json::json!(true));
    }
}
