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

/// One reading of the machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    /// `None` on a desktop: no battery is not the same as an empty one, and a
    /// strip that paints 0% on a machine with no battery is a strip that lies.
    pub battery: Option<Battery>,
    /// Whether the machine has a working route to the internet.
    pub network: bool,
    /// Whether a Bluetooth radio is present and switched on.
    pub bluetooth: bool,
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
            "bluetooth": self.bluetooth,
        })
    }
}

/// Read the machine now.
pub fn read() -> Status {
    Status {
        battery: battery(),
        network: network(),
        bluetooth: bluetooth(),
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
        };
        let json = status.json();
        // A desktop with no battery must not read as an empty one: the page draws
        // nothing, rather than 0%.
        assert!(json["battery"].is_null());
        assert_eq!(json["network"], serde_json::json!(true));
        assert_eq!(json["bluetooth"], serde_json::json!(false));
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
        };
        let json = status.json();
        assert_eq!(json["battery"]["percent"], serde_json::json!(82));
        assert_eq!(json["battery"]["charging"], serde_json::json!(true));
    }
}
