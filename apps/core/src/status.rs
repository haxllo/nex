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

#[cfg(windows)]
use windows::core::implement;
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFSensorActivitiesReport, IMFSensorActivitiesReportCallback,
    IMFSensorActivitiesReportCallback_Impl, IMFSensorActivityMonitor,
};
pub(crate) mod display;
pub(crate) mod notifications;
mod radio_policy;

/// The battery, when the machine has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Battery {
    /// 0-100 as Windows reports it.
    pub percent: u8,
    /// On mains power, so the strip can tell "charging" from "on battery".
    pub charging: bool,
}

/// One adapter, as the network panel lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NetworkAdapter {
    pub name: String,
    /// "wifi", "ethernet" or "other" - what the icon in the list is drawn from.
    pub kind: &'static str,
    /// The network a Wi-Fi adapter is joined to, when it is joined to one.
    ///
    /// `None` on a wired adapter, and on a Wi-Fi adapter that is up but not
    /// associated - "Wi-Fi, no network" is a different answer from "not on Wi-Fi",
    /// and the panel says which one it is instead of leaving a row that reads as a
    /// broken connection.
    pub ssid: Option<String>,
    /// Selected as the primary/default route, not necessarily every live link.
    pub connected: bool,
    /// Operational interface state; kept separate from preferred route.
    #[serde(skip)]
    pub(crate) link_up: bool,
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
        GetAdaptersAddresses, GetBestInterface, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
        IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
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
    /// The address the route is asked about: 1.1.1.1 in network byte order. It is not
    /// contacted - this only asks the routing table which interface it would use.
    const BEST_PROBE_ADDRESS: u32 = u32::from_be_bytes([1, 1, 1, 1]);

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

    // (adapter, interface index, has a default gateway, oper up).
    let mut out: Vec<(NetworkAdapter, u32, bool, bool)> = Vec::new();
    let mut node = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: the list lives in `buffer` for the whole walk and is NULL-terminated.
    while let Some(adapter) = unsafe { node.as_ref() } {
        node = adapter.Next;
        // Loopback is always up and never carries anything, and virtual switches
        // (WSL, Hyper-V) are up on every machine that has them - this machine's first
        // real list read "Ethernet, Loopback Pseudo-Interface 1, vEthernet (Default
        // Switch), vEthernet (WSL)", which is a device manager, not a status.
        if adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
            continue;
        }
        let name = unsafe { wide_string(adapter.FriendlyName) };
        if name.is_empty() {
            continue;
        }
        let description = unsafe { wide_string(adapter.Description) };
        if virtual_adapter(&name, &description) {
            continue;
        }
        let oper_up = adapter.OperStatus == IfOperStatusUp;
        let kind = match adapter.IfType {
            IF_TYPE_IEEE80211 => "wifi",
            IF_TYPE_ETHERNET_CSMACD => "ethernet",
            _ => "other",
        };
        // Only a Wi-Fi adapter has an SSID, and only the connected one answers: a
        // machine with two radios would otherwise show the other radio's network on
        // this adapter's row.
        let ssid = if kind == "wifi" {
            unsafe { wifi_ssid(adapter.Anonymous1.Anonymous.IfIndex) }
        } else {
            None
        };
        // SAFETY: `GetAdaptersAddresses` fills this union; `IfIndex` is the member it
        // sets on every adapter row.
        let index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
        let has_gateway = !adapter.FirstGatewayAddress.is_null();
        out.push((
            NetworkAdapter {
                name,
                kind,
                ssid,
                connected: false,
                link_up: oper_up,
            },
            index,
            has_gateway,
            oper_up,
        ));
    }

    // Which adapter actually carries the internet, asked of Windows rather than
    // guessed from a name: `GetBestInterface` toward a public address returns the
    // interface the routing table would use. It marks a row now instead of
    // filtering the list - the panel shows what is connected and what else is
    // available, rather than pretending a machine with two adapters has one.
    let mut best: u32 = 0;
    // SAFETY: `best` is a live out parameter; the destination is a constant.
    let asked = unsafe { GetBestInterface(BEST_PROBE_ADDRESS, &mut best) } == 0 && best != 0;
    let best_matches = asked && out.iter().any(|(_, index, _, _)| *index == best);
    for (adapter, index, has_gateway, oper_up) in &mut out {
        adapter.connected = *oper_up
            && if best_matches {
                *index == best
            } else {
                *has_gateway || !asked
            };
    }
    out.sort_by_key(|(adapter, _, _, _)| !adapter.connected);
    out.into_iter().map(|(adapter, _, _, _)| adapter).collect()
}

/// Adapters that are software, not hardware.
///
/// The best-route filter used to hide these by accident; now that every adapter is
/// listed, they have to be named out. A device manager is not a status.
fn virtual_adapter(name: &str, description: &str) -> bool {
    let text = format!("{name} {description}").to_ascii_lowercase();
    [
        "hyper-v",
        "vethernet",
        "wsl",
        "virtualbox",
        "vmware",
        "loopback",
        "tap-",
        "tun",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

#[cfg(not(windows))]
fn networks() -> Vec<NetworkAdapter> {
    Vec::new()
}

/// The network the Wi-Fi adapter at `if_index` is joined to, if any.
///
/// `WlanQueryInterface` with `wlan_intf_opcode_current_connection` rather than
/// `netsh` or the WLAN profile store: a profile is what the machine *remembers*
/// joining, and the connection is what it is joined to now. The two disagree every
/// time a network drops.
///
/// The adapter is matched by its interface index, not by its name or by taking the
/// first Wi-Fi interface: a machine with two radios has two, and the first is not
/// necessarily the connected one.
#[cfg(windows)]
unsafe fn wifi_ssid(if_index: u32) -> Option<String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        ConvertInterfaceGuidToLuid, ConvertInterfaceLuidToIndex,
    };
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle, WlanEnumInterfaces,
        WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, wlan_intf_opcode_current_connection,
    };

    /// The WLAN client version: 2 is Vista and later, and there is no later one.
    const CLIENT_VERSION: u32 = 2;
    /// `DOT11_SSID.ucSSID` is a fixed 32-byte field, whatever the length says.
    const MAX_SSID: usize = 32;

    let mut negotiated: u32 = 0;
    let mut client: HANDLE = std::ptr::null_mut();
    // SAFETY: all pointers below are out parameters the API fills, and every
    // allocation it returns is freed with `WlanFreeMemory` on this thread.
    if unsafe { WlanOpenHandle(CLIENT_VERSION, std::ptr::null(), &mut negotiated, &mut client) } != 0
    {
        return None;
    }

    let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    if unsafe { WlanEnumInterfaces(client, std::ptr::null(), &mut list) } != 0 || list.is_null() {
        unsafe { WlanCloseHandle(client, std::ptr::null()) };
        return None;
    }

    let mut out = None;
    unsafe {
        // `InterfaceInfo` is a one-element array in the type and a
        // `dwNumberOfItems`-element array in fact; the slice is the documented way
        // to read the rest of it.
        let interfaces = std::slice::from_raw_parts(
            (*list).InterfaceInfo.as_ptr(),
            (*list).dwNumberOfItems as usize,
        );
        for interface in interfaces {
            // Match the WLAN GUID to the actual interface index before querying.
            // Two radios can be on different networks; never borrow another SSID.
            let mut luid = std::mem::zeroed();
            let mut index = 0u32;
            if ConvertInterfaceGuidToLuid(&interface.InterfaceGuid, &mut luid) != 0
                || ConvertInterfaceLuidToIndex(&luid, &mut index) != 0
                || index != if_index
            {
                continue;
            }
            let mut size = 0u32;
            let mut data: *mut c_void = std::ptr::null_mut();
            let mut kind = 0;
            let result = WlanQueryInterface(
                client,
                &interface.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                std::ptr::null(),
                &mut size,
                &mut data,
                &mut kind,
            );
            if result != 0 || data.is_null() {
                continue;
            }
            if (size as usize) < std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
                WlanFreeMemory(data);
                continue;
            }
            let connection = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            // The SSID arrives as bytes, not UTF-16: it is a raw 802.11 field and an
            // SSID is allowed to be any bytes at all, so lossy is the honest decode.
            let ssid = &connection.wlanAssociationAttributes.dot11Ssid;
            let len = (ssid.uSSIDLength as usize).min(MAX_SSID);
            let found = if len > 0 {
                let name = String::from_utf8_lossy(&ssid.ucSSID[..len]).to_string();
                let name = name.trim().to_string();
                if name.is_empty() { None } else { Some(name) }
            } else {
                None
            };
            WlanFreeMemory(data);
            if found.is_some() {
                out = found;
                break;
            }
        }
        WlanFreeMemory(list as *const c_void);
    }
    unsafe { WlanCloseHandle(client, std::ptr::null()) };
    out
}

/// One scanned Wi-Fi network. `profile` is Windows' saved-profile name for a
/// known network, empty when there is none; it is never sent to a renderer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 0-100 as reported by WLAN.
    pub signal: u8,
    pub secure: bool,
    pub known: bool,
    pub connected: bool,
    pub profile: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WifiConnect {
    Connected,
    /// Secured and unknown: joining needs a password prompt, which belongs
    /// to Windows Settings, not a silent retry here.
    NeedsPassword,
}

fn dedupe_wifi(mut found: Vec<WifiNetwork>) -> Vec<WifiNetwork> {
    let mut out: Vec<WifiNetwork> = Vec::new();
    for w in found.drain(..) {
        match out.iter_mut().find(|o| o.ssid == w.ssid) {
            Some(o) => {
                o.signal = o.signal.max(w.signal);
                o.known |= w.known;
                o.secure |= w.secure;
                o.connected |= w.connected;
                if o.profile.is_empty() {
                    o.profile = w.profile;
                }
            }
            None => out.push(w),
        }
    }
    out.sort_by_key(|w| (!w.connected, !w.known, std::cmp::Reverse(w.signal)));
    out.truncate(32);
    out
}

#[cfg(windows)]
struct Wlan {
    handle: windows_sys::Win32::Foundation::HANDLE,
    interface: windows_sys::core::GUID,
}

#[cfg(windows)]
impl Wlan {
    fn open() -> Option<Self> {
        use windows_sys::Win32::NetworkManagement::WiFi::{
            WLAN_INTERFACE_INFO_LIST, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle,
        };
        unsafe {
            let (mut version, mut handle) = (0u32, std::ptr::null_mut());
            if WlanOpenHandle(2, std::ptr::null_mut(), &mut version, &mut handle) != 0 {
                return None;
            }
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            let mut w = Wlan { handle, interface: windows_sys::core::GUID::default() };
            if WlanEnumInterfaces(handle, std::ptr::null_mut(), &mut list) != 0 || list.is_null() {
                return None;
            }
            let found = (*list).dwNumberOfItems > 0;
            if found {
                w.interface = (*list).InterfaceInfo[0].InterfaceGuid;
            }
            WlanFreeMemory(list.cast());
            found.then_some(w)
        }
    }

    fn list(&self) -> Result<Vec<WifiNetwork>, String> {
        use windows_sys::Win32::NetworkManagement::WiFi::{
            WLAN_AVAILABLE_NETWORK_LIST, WlanFreeMemory, WlanGetAvailableNetworkList,
        };
        unsafe {
            let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
            let code = WlanGetAvailableNetworkList(
                self.handle,
                &self.interface,
                0,
                std::ptr::null_mut(),
                &mut list,
            );
            if code != 0 || list.is_null() {
                return Err(format!("available networks unavailable ({code})"));
            }
            let items =
                std::slice::from_raw_parts((*list).Network.as_ptr(), (*list).dwNumberOfItems as usize);
            let out: Vec<WifiNetwork> = items
                .iter()
                .filter_map(|n| {
                    let s = &n.dot11Ssid;
                    let len = (s.uSSIDLength as usize).min(32);
                    let ssid = String::from_utf8_lossy(&s.ucSSID[..len]).into_owned();
                    (!ssid.is_empty()).then(|| WifiNetwork {
                        ssid,
                        signal: n.wlanSignalQuality.min(100) as u8,
                        secure: n.bSecurityEnabled != 0,
                        known: n.dwFlags & 2 != 0,
                        connected: n.dwFlags & 1 != 0,
                        profile: wide_string(n.strProfileName.as_ptr()),
                    })
                })
                .collect();
            WlanFreeMemory(list.cast());
            Ok(dedupe_wifi(out))
        }
    }
}

#[cfg(windows)]
impl Drop for Wlan {
    fn drop(&mut self) {
        use windows_sys::Win32::NetworkManagement::WiFi::WlanCloseHandle;
        unsafe {
            let _ = WlanCloseHandle(self.handle, std::ptr::null_mut());
        }
    }
}

#[cfg(windows)]
fn wifi_networks_fresh() -> Vec<WifiNetwork> {
    Wlan::open().and_then(|w| w.list().ok()).unwrap_or_default()
}

#[cfg(not(windows))]
fn wifi_networks_fresh() -> Vec<WifiNetwork> {
    Vec::new()
}

static WIFI_CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<WifiNetwork>)>> =
    std::sync::Mutex::new(None);

/// Scanned networks, cached briefly: a WLAN scan is a radio operation and
/// the status poll must not run one on every read.
pub fn wifi_networks() -> Vec<WifiNetwork> {
    let mut slot = WIFI_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((at, list)) = slot.as_ref()
        && at.elapsed() < std::time::Duration::from_secs(5)
    {
        return list.clone();
    }
    let list = wifi_networks_fresh();
    *slot = Some((std::time::Instant::now(), list.clone()));
    list
}

/// A join/leave changed the network list; make the next status read rescan
/// instead of showing the previous connected state for the cache lifetime.
pub fn invalidate_wifi_cache() {
    if let Ok(mut slot) = WIFI_CACHE.lock() {
        *slot = None;
    }
}

#[cfg(windows)]
fn open_wifi_profile(ssid: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let s = esc(ssid);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{s}</name><SSIDConfig><SSID><name>{s}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>manual</connectionMode><MSM><security><authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption></security></MSM></WLANProfile>"
    )
}

/// Join a scanned network when Windows can do it without asking us for a
/// password: already-connected, a saved profile, or an open network. A
/// secured unknown network is reported, never guessed at. Re-lists first so
/// a stale row cannot join a network that has gone or changed kind.
pub fn connect_wifi(ssid: &str) -> Result<WifiConnect, String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::NetworkManagement::WiFi::{
            WLAN_CONNECTION_PARAMETERS, WlanConnect, WlanSetProfile, dot11_BSS_type_any,
            wlan_connection_mode_profile,
        };
        let wlan = Wlan::open().ok_or("no Wi-Fi interface available")?;
        let found = wlan
            .list()?
            .into_iter()
            .find(|w| w.ssid == ssid)
            .ok_or("network is no longer available")?;
        if found.connected {
            return Ok(WifiConnect::Connected);
        }
        let profile = if found.known && !found.profile.is_empty() {
            found.profile.clone()
        } else if !found.secure {
            let xml: Vec<u16> = open_wifi_profile(&found.ssid)
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut reason = 0u32;
            let code = unsafe {
                WlanSetProfile(
                    wlan.handle,
                    &wlan.interface,
                    0,
                    xml.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut reason,
                )
            };
            if code != 0 {
                return Err(format!("could not save Wi-Fi profile ({code})"));
            }
            found.ssid.clone()
        } else {
            return Ok(WifiConnect::NeedsPassword);
        };
        let name: Vec<u16> = profile.encode_utf16().chain(std::iter::once(0)).collect();
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: name.as_ptr(),
            dot11BssType: dot11_BSS_type_any,
            ..Default::default()
        };
        let code = unsafe {
            WlanConnect(wlan.handle, &wlan.interface, &params, std::ptr::null_mut())
        };
        if code != 0 {
            return Err(format!("could not join Wi-Fi network ({code})"));
        }
        invalidate_wifi_cache();
        Ok(WifiConnect::Connected)
    }
    #[cfg(not(windows))]
    {
        let _ = ssid;
        Err("Wi-Fi is unavailable".into())
    }
}

/// Leave the current Wi-Fi network. The panel's connected row is its
/// disconnect affordance, mirroring the scan list's own vocabulary.
pub fn disconnect_wifi() -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::NetworkManagement::WiFi::WlanDisconnect;
        let wlan = Wlan::open().ok_or("no Wi-Fi interface available")?;
        let code = unsafe { WlanDisconnect(wlan.handle, &wlan.interface, std::ptr::null_mut()) };
        if code != 0 {
            return Err(format!("could not disconnect Wi-Fi ({code})"));
        }
        invalidate_wifi_cache();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("Wi-Fi is unavailable".into())
    }
}

/// Classic Bluetooth devices Windows reports without doing an inquiry. Neither
/// a remembered name nor a live device implies that a generic Connect API exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothDevice {
    /// Windows Bluetooth Class of Device, independent of the user-editable name.
    pub class: u32,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
}

// Preserve the old status wire format (names only) for the remaining consumers.
fn bluetooth_names<S: serde::Serializer>(devices: &[BluetoothDevice], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(devices.iter().map(|d| &d.name))
}

/// The classic devices the Bluetooth radio remembers and their observed state.
///
/// Remembered and authenticated, not scanning: `fIssueInquiry` is off, so this is
/// the list Windows already holds and not a discovery pass that would spin the radio
/// for seconds every ten seconds. A radio that is off reports nothing, and the panel
/// says so rather than showing an empty list as "no devices".
#[cfg(windows)]
fn bluetooth_devices() -> Vec<BluetoothDevice> {
    use windows_sys::Win32::Devices::Bluetooth::{
        BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
        BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice,
    };

    // A bounded snapshot of remembered/connected classic devices; no pairing
    // inquiry and no attempt to connect. Null radio means all local radios.
    const MAX_DEVICES: usize = 65;
    let mut out = Vec::new();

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
        hRadio: std::ptr::null_mut(),
    };

    let found = unsafe { BluetoothFindFirstDevice(&search, &mut info) };
    if !found.is_null() {
        loop {
            let end = info.szName.iter().position(|unit| *unit == 0).unwrap_or(info.szName.len());
            let name = String::from_utf16_lossy(&info.szName[..end]);
            if !name.trim().is_empty() {
                out.push(BluetoothDevice {
                    class: info.ulClassofDevice,
                    name,
                    connected: info.fConnected != 0,
                    paired: info.fAuthenticated != 0,
                });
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
    out.sort_by_key(|device| !device.connected);
    out
}

#[cfg(not(windows))]
fn bluetooth_devices() -> Vec<BluetoothDevice> {
    Vec::new()
}

/// A radio the strip can switch, and whether it is on.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct RadioSwitch {
    /// "wifi" or "bluetooth" - what the row is, not what the API calls it.
    pub kind: &'static str,
    pub on: bool,
    /// The radio's own name, for a machine with two of one kind.
    pub name: String,
    /// Local-only WinRT interface ID; never serialize, log or send to GPUI.
    #[serde(skip)]
    pub(crate) device_id: String,
    #[serde(skip)]
    pub(crate) controllable: bool,
}

// Keep OS identifiers out of diagnostic formatting, not just JSON.
impl std::fmt::Debug for RadioSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadioSwitch")
            .field("kind", &self.kind)
            .field("on", &self.on)
            .field("name", &self.name)
            .field("controllable", &self.controllable)
            .finish_non_exhaustive()
    }
}

/// Whether the microphone and camera are in use right now.
///
/// The macOS privacy dots, in the place a Windows app can actually read them: the
/// per-app `LastUsedTimeStop` in `CapabilityAccessManager`. A zero stop time means the
/// capability is held open at this instant, which is exactly what the dot means.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Privacy {
    pub microphone: bool,
    pub camera: bool,
}

/// The default output device's volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Audio {
    pub percent: u8,
    pub muted: bool,
}

/// One toast the shell still holds, for the bar's notification panel.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct NotificationEntry {
    // Host-only receipt. The legacy JSON timestamp loses sub-second precision.
    #[serde(skip)]
    pub(crate) ticks: i64,
    #[serde(skip)]
    pub(crate) app_id: String,
    /// The shell's id, which is what dismissing it takes.
    pub id: u32,
    pub app: String,
    pub title: String,
    pub body: String,
    /// Unix seconds.
    pub created: i64,
}

impl std::fmt::Debug for NotificationEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NotificationEntry(<redacted>)")
    }
}

/// One reading of the machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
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
    /// Scanned Wi-Fi networks from the first WLAN interface. Skipped on the
    /// wire: the list is a panel input, not strip state, and rescanning is
    /// cached in `wifi_networks` rather than serialized every poll.
    #[serde(skip)]
    pub wifi_networks: Vec<WifiNetwork>,
    /// Whether a Bluetooth radio is present and switched on.
    pub bluetooth: bool,
    /// Remembered/connected classic devices as reported by Windows.
    #[serde(serialize_with = "bluetooth_names")]
    pub bluetooth_devices: Vec<BluetoothDevice>,
    /// The default output device's level, when Core Audio answers.
    pub audio: Option<Audio>,
    /// The default capture device's level, when Core Audio answers.
    pub microphone: Option<Audio>,
    /// Microphone and camera in use, as the privacy dots show.
    pub privacy: Privacy,
    /// The radios the strip can switch: Wi-Fi, Bluetooth.
    pub radios: Vec<RadioSwitch>,
    /// Recent rejected commands, local-only and tied to radio identity.
    #[serde(skip)]
    pub(crate) radio_failures: Vec<RadioFailure>,
    /// Monitor brightness 0-100, when the panel answers. `None` on a display that
    /// cannot report it, so the row is hidden rather than shown dead.
    pub brightness: Option<u8>,
    /// Local AppBar worker ticket; the renderer cannot name a monitor.
    #[serde(skip)]
    pub(crate) brightness_generation: u64,
    /// Do Not Disturb: Windows' toast suppression, which is the closest thing the
    /// platform offers to a focus mode.
    pub dnd: bool,
    /// Recent toasts, newest first.
    pub notifications: Vec<NotificationEntry>,
    /// Whether the shell granted notification-history access. `None` until the
    /// worker has asked, so the page stays quiet instead of claiming "denied".
    pub notifications_available: Option<bool>,
    /// Per-application levels, for the mixer under the volume panel.
    pub app_volumes: Vec<crate::audio_mixer::AppVolume>,
    /// Playback endpoints, active first.
    pub output_devices: Vec<crate::audio_mixer::AudioDevice>,
    /// Capture endpoints, active first.
    pub input_devices: Vec<crate::audio_mixer::AudioDevice>,
}

impl Status {
    /// A failed command is only shown for the same current radio and state,
    /// never for a replacement device or if Windows has since applied it.
    pub(crate) fn radio_change_failed(&self, radio: &RadioSwitch) -> bool {
        self.radio_failures.iter().any(|failure| failure.matches(radio, std::time::Instant::now()))
    }

    /// The same wire representation consumed by the WebView bar.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!(self)
    }
}

/// Read the machine now.
pub fn read() -> Status {
    let mut status = read_with_brightness(brightness(), 0);
    notifications::update_page(true, &mut status);
    status
}

pub(crate) fn read_with_brightness(level: Option<u8>, generation: u64) -> Status {
    Status {
        battery: battery(),
        network: network(),
        networks: networks(),
        wifi_networks: wifi_networks(),
        bluetooth: bluetooth(),
        bluetooth_devices: bluetooth_devices(),
        audio: audio(),
        microphone: microphone(),
        privacy: privacy_now(),
        radios: radios(),
        radio_failures: radio_failures(),
        brightness: level,
        brightness_generation: generation,
        dnd: dnd(),
        notifications: Vec::new(),
        notifications_available: None,
        // Read from the worker's cache: `sessions()` and `devices()` are COM calls, and
        // COM on the bar's thread is WebView2's STA - calling it there is what made
        // WebView2 refuse its environment with "Cannot change thread mode after it is
        // set". The worker owns the apartment and publishes the answers.
        app_volumes: app_volumes(),
        output_devices: output_devices(),
        input_devices: input_devices(),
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
static MIC_PERCENT: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(AUDIO_UNKNOWN);
static MIC_MUTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static AUDIO_TX: std::sync::OnceLock<std::sync::mpsc::Sender<AudioCmd>> = std::sync::OnceLock::new();

// An audio command can return before the next slow status poll. Refresh just
// the audio projection on the owner loop, without touching other devices.
static AUDIO_UPDATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "gpui-panel")]
pub(crate) fn take_audio_update() -> bool {
    AUDIO_UPDATED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

#[cfg(feature = "gpui-panel")]
pub(crate) fn apply_checked_audio(action: crate::audio_mixer::checked::Action) {
    let _ = audio_thread().send(AudioCmd::Checked(action));
}

#[cfg(feature = "gpui-panel")]
pub(crate) fn refresh_audio_cache(machine: &mut Status) {
    machine.audio = audio();
    machine.microphone = microphone();
    machine.app_volumes = app_volumes();
    machine.output_devices = output_devices();
    machine.input_devices = input_devices();
}

fn replace_audio_reading<T: PartialEq>(slot: &std::sync::Mutex<Vec<T>>, value: Vec<T>) -> bool {
    if let Ok(mut guard) = slot.lock() && *guard != value {
        *guard = value;
        true
    } else {
        false
    }
}

enum AudioCmd {
    Checked(crate::audio_mixer::checked::Action),
    Set(u8),
    Mute(bool),
    /// The capture endpoint's level and mute.
    SetMic(u8),
    MuteMic(bool),
    /// Make one endpoint the system default.
    SetDevice { id: String },
    /// One application's level, by session identifier.
    SetApp { id: String, percent: u8 },
}

/// The mixer and the device list, as the worker last saw them.
static MIXER: std::sync::OnceLock<std::sync::Mutex<Vec<crate::audio_mixer::AppVolume>>> =
    std::sync::OnceLock::new();
static DEVICES: std::sync::OnceLock<std::sync::Mutex<Vec<crate::audio_mixer::AudioDevice>>> =
    std::sync::OnceLock::new();
static INPUT_DEVICES: std::sync::OnceLock<std::sync::Mutex<Vec<crate::audio_mixer::AudioDevice>>> =
    std::sync::OnceLock::new();

fn mixer_slot() -> &'static std::sync::Mutex<Vec<crate::audio_mixer::AppVolume>> {
    MIXER.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn devices_slot() -> &'static std::sync::Mutex<Vec<crate::audio_mixer::AudioDevice>> {
    DEVICES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn input_devices_slot() -> &'static std::sync::Mutex<Vec<crate::audio_mixer::AudioDevice>> {
    INPUT_DEVICES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Per-application levels, from the worker's last pass.
fn app_volumes() -> Vec<crate::audio_mixer::AppVolume> {
    let _ = audio_thread();
    mixer_slot()
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default()
}

/// Playback endpoints, from the worker's last pass.
fn output_devices() -> Vec<crate::audio_mixer::AudioDevice> {
    let _ = audio_thread();
    devices_slot()
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default()
}

/// Capture endpoints, from the worker's last pass.
fn input_devices() -> Vec<crate::audio_mixer::AudioDevice> {
    let _ = audio_thread();
    input_devices_slot()
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default()
}

/// Set one application's level, 0-100.
pub fn set_app_volume(id: &str, percent: u8) {
    let _ = audio_thread().send(AudioCmd::SetApp {
        id: id.to_string(),
        percent,
    });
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
                use std::time::{Duration, Instant};

                // The volume read is cheap; the mixer and the device list are a
                // COM enumerate plus a process name per session. A command wakes
                // this thread at once so a slider follows the hand, but the slow
                // scan keeps its own clock so a drag cannot run it per pixel.
                let scan_every = Duration::from_secs(2);
                let mut next_scan = Instant::now();
                let rescan = std::cell::Cell::new(false);
                let mut earliest_forced = Instant::now();
                let levels = || (
                    AUDIO_PERCENT.load(Ordering::Relaxed), AUDIO_MUTED.load(Ordering::Relaxed),
                    MIC_PERCENT.load(Ordering::Relaxed), MIC_MUTED.load(Ordering::Relaxed),
                );
                let apply = |command: AudioCmd| {
                    let _ = match command {
                        AudioCmd::Checked(action) => {
                            let needs_scan = !matches!(&action, crate::audio_mixer::checked::Action::Endpoint { .. });
                            let result = crate::audio_mixer::checked::apply(action);
                            if let Err(error) = &result {
                                crate::logging::warn(&format!("[nex][status] audio action declined: {error}"));
                            }
                            if needs_scan { rescan.set(true); }
                            result
                        }
                        AudioCmd::Set(percent) => {
                            crate::media::set_volume(percent as f32 / 100.0)
                        }
                        AudioCmd::Mute(muted) => crate::media::set_muted(muted),
                        AudioCmd::SetMic(percent) => {
                            crate::media::set_microphone_volume(percent as f32 / 100.0)
                        }
                        AudioCmd::MuteMic(muted) => crate::media::set_microphone_muted(muted),
                        AudioCmd::SetDevice { id } => {
                            let result = crate::audio_mixer::set_default_device(&id);
                            if let Err(error) = &result {
                                crate::logging::warn(&format!(
                                    "[nex][status] default device: {error}"
                                ));
                            }
                            result
                        }
                        AudioCmd::SetApp { id, percent } => {
                            crate::audio_mixer::set_session_volume(&id, percent)
                        }
                    };
                };

                loop {
                    // Apply what the strip asked for before reading: a level pushed
                    // by the slider must not be overwritten by the reading taken
                    // before it landed.
                    while let Ok(command) = rx.try_recv() {
                        apply(command);
                    }
                    let before = levels();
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
                    match crate::media::microphone_state() {
                        Some((level, muted)) => {
                            MIC_PERCENT.store(
                                (level.clamp(0.0, 1.0) * 100.0).round() as u8,
                                Ordering::Relaxed,
                            );
                            MIC_MUTED.store(muted, Ordering::Relaxed);
                        }
                        None => MIC_PERCENT.store(AUDIO_UNKNOWN, Ordering::Relaxed),
                    }
                    // The mixer and the device list: a COM enumerate plus a process
                    // name per session, which is why it is not on the frame path. Two
                    // seconds is faster than a person switches windows and slower than
                    // the traffic of a machine with twenty sessions open.
                    let now = Instant::now();
                    let forced = rescan.get() && now >= earliest_forced;
                    let mut changed = before != levels();
                    if forced || now >= next_scan {
                        next_scan = now + scan_every;
                        earliest_forced = now + Duration::from_millis(200);
                        rescan.set(false);
                        changed |= replace_audio_reading(mixer_slot(), crate::audio_mixer::sessions());
                        changed |= replace_audio_reading(devices_slot(), crate::audio_mixer::devices());
                        changed |= replace_audio_reading(input_devices_slot(), crate::audio_mixer::input_devices());
                    }
                    if changed { AUDIO_UPDATED.store(true, Ordering::Release); }
                    // Sleep to the next scan, unless a command arrives first. The
                    // fixed two-second sleep this replaces is why the volume
                    // lagged behind the slider by up to two seconds.
                    let deadline = if rescan.get() { next_scan.min(earliest_forced) } else { next_scan };
                    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(command) => apply(command),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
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

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RadioFailure {
    device_id: String,
    wanted: bool,
    at: std::time::Instant,
}
impl RadioFailure {
    fn matches(&self, radio: &RadioSwitch, now: std::time::Instant) -> bool {
        self.device_id == radio.device_id
            && self.wanted != radio.on
            && now.saturating_duration_since(self.at) < std::time::Duration::from_secs(8)
    }
}
impl std::fmt::Debug for RadioFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RadioFailure(<redacted>)")
    }
}
static RADIO_FAILURES: std::sync::Mutex<Vec<RadioFailure>> = std::sync::Mutex::new(Vec::new());

fn radio_failures() -> Vec<RadioFailure> {
    RADIO_FAILURES.lock().map(|mut rows| {
        rows.retain(|failure| failure.at.elapsed() < std::time::Duration::from_secs(8));
        rows.clone()
    }).unwrap_or_default()
}

// At most two recent changes; replacement IDs and
// transient failures never stay latched. Do not expose hardware IDs in logs.
#[cfg(windows)]
fn note_radio_result(device_id: &str, on: bool, failed: bool) {
    if let Ok(mut rows) = RADIO_FAILURES.lock() {
        rows.retain(|failure| failure.device_id != device_id
            && failure.at.elapsed() < std::time::Duration::from_secs(8));
        if failed {
            if rows.len() >= 2 {
                rows.remove(0);
            }
            rows.push(RadioFailure {
                device_id: device_id.into(),
                wanted: on,
                at: std::time::Instant::now(),
            });
        }
    }
    RADIO_UPDATED.store(true, std::sync::atomic::Ordering::Release);
}

/// The radios last read by the machine worker.
static RADIOS: std::sync::OnceLock<std::sync::Mutex<Vec<RadioSwitch>>> = std::sync::OnceLock::new();

/// What the page can ask a radio to do.
#[cfg(windows)]
enum RadioCmd {
    Set {
        kind: String,
        on: bool,
        device_id: String,
    },
}

#[cfg(windows)]
static RADIO_TX: std::sync::OnceLock<std::sync::mpsc::Sender<RadioCmd>> = std::sync::OnceLock::new();

#[cfg(windows)]
static RADIO_UPDATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
pub(crate) fn take_radio_update() -> bool {
    RADIO_UPDATED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

fn radios_slot() -> &'static std::sync::Mutex<Vec<RadioSwitch>> {
    RADIOS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// The radios the strip can switch, from the worker's last pass.
fn radios() -> Vec<RadioSwitch> {
    #[cfg(windows)]
    let _ = radio_worker();
    radios_slot()
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default()
}

/// Switch a radio on or off.
///
/// `Windows.Devices.Radios` and not the Win32 APIs: the radio APIs that predate it all
/// require elevation, which would make a Wi-Fi button on the strip ask for a UAC prompt.
/// The WinRT path switches the same radios the Settings app does, unelevated.
pub fn set_radio(kind: &str, on: bool) {
    // Older bar callers know only the kind. Never guess between two radios.
    if let Some(r) = radios_slot()
        .lock()
        .ok()
        .and_then(|rows| radio_policy::unique(rows.iter().filter(|r| r.kind == kind)).cloned())
    {
        set_checked_radio(&r, on);
    }
}

/// A delayed click is conditional, not a request to toggle whichever adapter
/// happens to enumerate first. The worker repeats the identity/state check.
pub(crate) fn set_checked_radio(r: &RadioSwitch, on: bool) {
    #[cfg(windows)]
    if r.controllable && r.on != on && !r.device_id.is_empty() {
        let _ = radio_worker().send(RadioCmd::Set {
            kind: r.kind.to_string(),
            on,
            device_id: r.device_id.clone(),
        });
    }
    #[cfg(not(windows))]
    let _ = (r, on);
}

/// Start the radio worker, once per process, and hand back its command channel.
///
/// On its own thread for the same reason as the volume reader: WinRT needs an
/// apartment, and the bar's thread is WebView2's STA. Blocking on `IAsyncOperation`
/// there is what made WebView2 refuse to create its environment once already.
#[cfg(windows)]
fn radio_worker() -> &'static std::sync::mpsc::Sender<RadioCmd> {
    RADIO_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<RadioCmd>();
        let worker = std::thread::Builder::new()
            .name("nex-radio-status".into())
            .spawn(move || {
                // WinRT needs an apartment on this thread. Multithreaded, because this
                // worker blocks on `IAsyncOperation::get()` and a single-threaded
                // apartment would deadlock waiting on itself.
                if let Err(error) = unsafe {
                    windows::Win32::System::WinRT::RoInitialize(
                        windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
                    )
                } {
                    crate::logging::warn(&format!("[nex][status] RoInitialize: {error}"));
                }
                loop {
                    match read_radios() {
                        Ok(found) => {
                            if let Ok(mut slot) = radios_slot().lock()
                                && *slot != found
                            {
                                *slot = found;
                                RADIO_UPDATED.store(true, std::sync::atomic::Ordering::Release);
                            }
                        }
                        Err(error) => {
                            if let Ok(mut slot) = radios_slot().lock()
                                && !slot.is_empty()
                            {
                                slot.clear();
                                RADIO_UPDATED.store(true, std::sync::atomic::Ordering::Release);
                            }
                            crate::logging::warn(&format!("[nex][status] radios: {error}"));
                        }
                    }
                    // Read periodically when idle, but never make a button press
                    // wait behind the five-second interval. OS ownership stays here.
                    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
                        Ok(RadioCmd::Set {
                            kind,
                            on,
                            device_id,
                        }) => {
                            let result = apply_radio(&kind, &device_id, on);
                            note_radio_result(&device_id, on, result.is_err());
                            if let Err(error) = result {
                                crate::logging::warn(&format!(
                                    "[nex][status] radio {kind} -> {on}: {error}"
                                ));
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
        if let Err(error) = worker {
            crate::logging::warn(&format!("[nex][status] radio thread: {error}"));
        }
        tx
    })
}

/// Every radio the platform reports, with its own name and state.
#[cfg(windows)]
fn read_radios() -> Result<Vec<RadioSwitch>, String> {
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};

    let selector = Radio::GetDeviceSelector().map_err(|e| format!("selector: {e}"))?;
    let infos = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .map_err(|e| format!("find radios: {e}"))?
        .get()
        .map_err(|e| format!("find radios (wait): {e}"))?;

    let mut out = Vec::new();
    for info in infos {
        let Ok(id) = info.Id() else { continue };
        let Ok(radio) = Radio::FromIdAsync(&id).map_err(|e| e.to_string()) else {
            continue;
        };
        let Ok(radio) = radio.get() else { continue };
        let Ok(kind) = radio.Kind() else { continue };
        let kind = match kind {
            RadioKind::WiFi => "wifi",
            RadioKind::Bluetooth => "bluetooth",
            // Mobile broadband and FM are radios too, and neither belongs on a strip
            // that has one button per kind.
            _ => continue,
        };
        let (on, controllable) = match radio.State() {
            Ok(RadioState::On) => (true, true),
            Ok(RadioState::Off) => (false, true),
            _ => (false, false),
        };
        let name = radio
            .Name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        out.push(RadioSwitch {
            kind,
            on,
            name,
            device_id: id.to_string_lossy(),
            controllable,
        });
    }
    Ok(out)
}

/// Legacy page actions are limited to its last published batch, too.
pub fn dismiss_notification(id: u32) {
    notifications::dismiss_page(Some(id));
}

pub fn clear_notifications() {
    notifications::dismiss_page(None);
}

/// One shell toast as a row, or `None` when it has no identity left.
fn notification_entry(
    item: &windows::UI::Notifications::UserNotification,
) -> Option<NotificationEntry> {
    let id = item.Id().ok()?;
    let info = item.AppInfo().ok()?;
    let app_id = info.AppUserModelId().ok()?.to_string_lossy();
    let ticks = item.CreationTime().ok()?.UniversalTime;
    if ticks <= 0 || app_id.is_empty() {
        return None;
    }
    let app = info.DisplayInfo().and_then(|display| display.DisplayName())
        .map(|name| name.to_string_lossy()).unwrap_or_default();
    let created = ticks / 10_000_000 - 11_644_473_600;
    let (title, body) = notification_text(item);
    Some(NotificationEntry {
        ticks,
        app_id,
        id,
        app,
        title,
        body,
        created,
    })
}

/// The first text lines of a toast: its title, then everything else.
fn notification_text(
    item: &windows::UI::Notifications::UserNotification,
) -> (String, String) {
    use windows::UI::Notifications::KnownNotificationBindings;

    let Ok(notification) = item.Notification() else {
        return (String::new(), String::new());
    };
    let Ok(visual) = notification.Visual() else {
        return (String::new(), String::new());
    };
    let Ok(template) = KnownNotificationBindings::ToastGeneric() else {
        return (String::new(), String::new());
    };
    let Ok(binding) = visual.GetBinding(&template) else {
        return (String::new(), String::new());
    };
    let Ok(texts) = binding.GetTextElements() else {
        return (String::new(), String::new());
    };
    let mut lines = Vec::new();
    for index in 0..texts.Size().unwrap_or(0) {
        let Ok(text) = texts.GetAt(index) else { continue };
        let Ok(value) = text.Text() else { continue };
        let value = value.to_string_lossy();
        let value = value.trim();
        if !value.is_empty() {
            lines.push(value.to_string());
        }
    }
    let title = lines.first().cloned().unwrap_or_default();
    let body = lines.get(1..).unwrap_or(&[]).join(" ");
    (title, body)
}

/// Switch one radio by kind.
#[cfg(windows)]
fn apply_radio(kind: &str, displayed_id: &str, on: bool) -> Result<(), String> {
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};
    let selector = Radio::GetDeviceSelector().map_err(|e| format!("selector: {e}"))?;
    let infos = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .map_err(|e| format!("find radios: {e}"))?
        .get()
        .map_err(|e| format!("find radios (wait): {e}"))?;

    let mut chosen = None;
    for info in infos {
        let Ok(id) = info.Id() else { continue };
        let Ok(radio) = Radio::FromIdAsync(&id).and_then(|pending| pending.get()) else {
            continue;
        };
        if !matches!(
            (radio.Kind(), kind),
            (Ok(RadioKind::WiFi), "wifi") | (Ok(RadioKind::Bluetooth), "bluetooth")
        ) {
            continue;
        }
        if chosen.is_some() {
            return Err("multiple matching radios; use Windows Settings".into());
        }
        chosen = Some((radio, id));
    }
    let (radio, id) = chosen.ok_or("radio no longer available")?;
    let state = match radio.State() {
        Ok(RadioState::On) => Some(true),
        Ok(RadioState::Off) => Some(false),
        _ => None,
    };
    if !radio_policy::still_matches(displayed_id, &id.to_string_lossy(), state, on) {
        return Err("radio identity or state changed; reopen the panel".into());
    }
    let wanted = if on { RadioState::On } else { RadioState::Off };
    let result = radio
        .SetStateAsync(wanted)
        .and_then(|op| op.get())
        .map_err(|e| format!("set state: {e}"))?;
    radio_access_result(result)
}

#[cfg(windows)]
fn radio_access_result(result: windows::Devices::Radios::RadioAccessStatus) -> Result<(), String> {
    use windows::Devices::Radios::RadioAccessStatus;
    if result == RadioAccessStatus::Allowed {
        Ok(())
    } else {
        Err("Windows did not allow the requested radio change".into())
    }
}
#[cfg(all(test, windows))]
#[test]
fn gpui_winrt_radio_change_requires_an_explicit_allowed_result() {
    use windows::Devices::Radios::RadioAccessStatus as S;
    assert!(radio_access_result(S::Allowed).is_ok());
    for denied in [S::DeniedByUser, S::DeniedBySystem, S::Unspecified] {
        assert!(radio_access_result(denied).is_err());
    }
}

/// Whether the microphone and camera are in use, from the consent store.
///
/// Windows records `LastUsedTimeStop` per app for each capability, and a zero means
/// "still open". Reading it is per-user, needs no elevation, and is the same signal
/// the privacy indicators in Settings are drawn from - so the strip and Settings
/// cannot disagree about whether something is watching.
#[cfg(windows)]
fn privacy() -> Privacy {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
        RegQueryValueExW,
    };

    /// The privacy store, under HKCU: no admin, and per user, which is the right
    /// scope for "is anything using my microphone".
    const ROOT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore";

    /// Is any app holding this capability open?
    ///
    /// Bounded: the store has one subkey per app that has ever asked, which runs to
    /// hundreds, and this is read on a ten-second clock.
    fn stop_is_zero(key: HKEY) -> bool {
        let mut value_name: Vec<u16> = "LastUsedTimeStop"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut kind = 0u32;
        let mut data = [0u8; 8];
        let mut size = data.len() as u32;
        // SAFETY: buffers and their sizes describe the same arrays.
        let read = unsafe {
            RegQueryValueExW(
                key,
                value_name.as_mut_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        // REG_QWORD, little endian: zero means the app still holds it.
        read == 0 && u64::from_le_bytes(data) == 0
    }

    fn any_in_use(capability: &str) -> bool {
        const MAX_APPS: u32 = 512;

        let path = format!("{ROOT}\\{capability}");
        let path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut root: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is NUL-terminated UTF-16 and `root` is a live out parameter;
        // the key is closed before return.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut root) } != 0 {
            return false;
        }

        let mut in_use = false;
        let mut index = 0u32;
        while !in_use && index < MAX_APPS {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            // SAFETY: the buffer and its length describe the same array; every other
            // out parameter is optional and passed as null.
            let opened = unsafe {
                RegEnumKeyExW(
                    root,
                    index,
                    name.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if opened != 0 {
                break;
            }
            index += 1;
            let child_name = name[..name_len as usize].to_vec();
            let sub: Vec<u16> = child_name
                .iter()
                .copied()
                .chain(std::iter::once(0))
                .collect();
            let mut child: HKEY = std::ptr::null_mut();
            // SAFETY: as above, with the child key closed below.
            if unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut child) } != 0 {
                continue;
            }
            let mut child_in_use = stop_is_zero(child);
            // Desktop apps are grouped under the `NonPackaged` subkey with one
            // nested key per executable, not directly under the capability.
            // Ignoring that level hid Chrome, Discord, OBS and other Win32
            // privacy users entirely.
            if !child_in_use
                && child_name == "NonPackaged".encode_utf16().collect::<Vec<u16>>()
            {
                let mut sub_index = 0u32;
                while !child_in_use && sub_index < MAX_APPS {
                    let mut grand_name = [0u16; 256];
                    let mut grand_len = grand_name.len() as u32;
                    // SAFETY: buffers and sizes describe the same arrays.
                    let sub_opened = unsafe {
                        RegEnumKeyExW(
                            child,
                            sub_index,
                            grand_name.as_mut_ptr(),
                            &mut grand_len,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    };
                    if sub_opened != 0 {
                        break;
                    }
                    sub_index += 1;
                    let grand_path: Vec<u16> = grand_name[..grand_len as usize]
                        .iter()
                        .copied()
                        .chain(std::iter::once(0))
                        .collect();
                    let mut grand: HKEY = std::ptr::null_mut();
                    // SAFETY: grand_path is NUL-terminated; grand is closed below.
                    if unsafe { RegOpenKeyExW(child, grand_path.as_ptr(), 0, KEY_READ, &mut grand) } != 0 {
                        continue;
                    }
                    child_in_use = stop_is_zero(grand);
                    // SAFETY: grand came from RegOpenKeyExW and is closed once.
                    unsafe { RegCloseKey(grand) };
                }
            }
            // SAFETY: `child` came from `RegOpenKeyExW` and is closed once.
            unsafe { RegCloseKey(child) };
            if child_in_use {
                in_use = true;
            }
        }
        // SAFETY: `root` came from `RegOpenKeyExW` and is closed once.
        unsafe { RegCloseKey(root) };
        in_use
    }

    Privacy {
        microphone: any_in_use("microphone"),
        camera: any_in_use("webcam"),
    }
}

static PRIVACY_MIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PRIVACY_CAM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(windows)]
static CAMERA_MONITOR_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Read the camera/microphone use bits for the AppBar's faster privacy poll.
///
/// Live detection runs on its own COM apartment thread: Core Audio capture
/// sessions for the microphone and the Media Foundation sensor activity
/// monitor for the camera. Windows 11 26200+ stopped updating the
/// CapabilityAccessManager usage times, so the registry is only a fallback.
pub(crate) fn privacy_now() -> Privacy {
    privacy_worker();
    Privacy {
        microphone: PRIVACY_MIC.load(std::sync::atomic::Ordering::Acquire),
        camera: PRIVACY_CAM.load(std::sync::atomic::Ordering::Acquire),
    }
}

fn privacy_worker() {
    static START: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    START.get_or_init(|| {
        let worker = std::thread::Builder::new()
            .name("nex-privacy-status".into())
            .spawn(|| {
                crate::media::ensure_com();
                #[cfg(windows)]
                let _camera_monitor = start_camera_monitor();
                loop {
                    let registry = privacy();
                    let microphone =
                        crate::audio_mixer::microphone_in_use() || registry.microphone;
                    #[cfg(windows)]
                    let camera = CAMERA_MONITOR_ACTIVE
                        .load(std::sync::atomic::Ordering::Acquire)
                        || registry.camera;
                    #[cfg(not(windows))]
                    let camera = registry.camera;
                    PRIVACY_MIC.store(microphone, std::sync::atomic::Ordering::Release);
                    PRIVACY_CAM.store(camera, std::sync::atomic::Ordering::Release);
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            });
        if let Err(error) = worker {
            crate::logging::warn(&format!("[nex][status] privacy thread: {error}"));
        }
    });
}

#[cfg(windows)]
#[implement(IMFSensorActivitiesReportCallback)]
struct SensorActivity;

#[cfg(windows)]
impl IMFSensorActivitiesReportCallback_Impl for SensorActivity_Impl {
    fn OnActivitiesReport(
        &self,
        sensoractivitiesreport: windows::core::Ref<'_, IMFSensorActivitiesReport>,
    ) -> windows::core::Result<()> {
        let streaming = unsafe {
            (|| -> windows::core::Result<bool> {
                let Some(report) = sensoractivitiesreport.as_ref() else {
                    return Ok(false);
                };
                for index in 0..report.GetCount()? {
                    let activity = report.GetActivityReport(index)?;
                    for process in 0..activity.GetProcessCount()? {
                        if activity
                            .GetProcessActivity(process)?
                            .GetStreamingState()?
                            .as_bool()
                        {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            })()
        }
        .unwrap_or(false);
        CAMERA_MONITOR_ACTIVE.store(streaming, std::sync::atomic::Ordering::Release);
        Ok(())
    }
}

#[cfg(windows)]
struct CameraMonitor {
    _callback: IMFSensorActivitiesReportCallback,
    _monitor: IMFSensorActivityMonitor,
}

#[cfg(windows)]
fn start_camera_monitor() -> Option<CameraMonitor> {
    use windows::Win32::Media::MediaFoundation::{
        IMFSensorActivitiesReportCallback, IMFSensorActivityMonitor, MFCreateSensorActivityMonitor,
        MFStartup, MFSTARTUP_LITE, MF_VERSION,
    };
    crate::media::ensure_com();
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE).ok()?;
        let callback: IMFSensorActivitiesReportCallback = SensorActivity.into();
        let monitor: IMFSensorActivityMonitor =
            MFCreateSensorActivityMonitor(&callback).ok()?;
        monitor.Start().ok()?;
        Some(CameraMonitor {
            _callback: callback,
            _monitor: monitor,
        })
    }
}

#[cfg(not(windows))]
fn privacy() -> Privacy {
    Privacy::default()
}

/// Monitor brightness, 0-100, when the display can report it.
///
/// `GetMonitorBrightness` through dxva2 rather than WMI: it is the documented call for
/// a display's own brightness, needs no COM, and answers `FALSE` on the many desktops
/// whose monitors do not expose DDC/CI - which is the answer the panel needs in order
/// to hide the row instead of showing a slider that does nothing.
#[cfg(windows)]
fn brightness() -> Option<u8> {
    display::Physical::open(display::Target::primary()?)?.level()
}

#[cfg(not(windows))]
fn brightness() -> Option<u8> {
    None
}

/// Set the primary monitor's brightness, 0-100.
#[cfg(windows)]
pub fn set_brightness(percent: u8) -> Result<(), String> {
    let target = display::Target::primary().ok_or("no primary display")?;
    display::Physical::open(target)
        .ok_or("no unambiguous brightness control")?
        .set(percent)
}

#[cfg(not(windows))]
pub fn set_brightness(_percent: u8) -> Result<(), String> {
    Err("not supported on this platform".to_string())
}

/// Where Windows stores the global toast switch.
#[cfg(windows)]
const TOASTS_ENABLED_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";

/// Whether Windows is suppressing notifications - the closest thing on this platform
/// to a focus mode.
#[cfg(windows)]
fn dnd() -> bool {
    registry_dword(TOASTS_ENABLED_PATH, "NOC_GLOBAL_SETTING_TOASTS_ENABLED").unwrap_or(1) == 0
}

#[cfg(not(windows))]
fn dnd() -> bool {
    false
}

/// Turn Windows' notification suppression on or off.
///
/// Said plainly because it is not the same thing macOS calls Focus: this is the global
/// "do not disturb" toast switch. A focus mode with schedules and app rules has no
/// public API on Windows 11, so shipping a button that claimed to be one would be a lie.
#[cfg(windows)]
pub fn set_dnd(enabled: bool) -> Result<(), String> {
    registry_write_dword(
        TOASTS_ENABLED_PATH,
        "NOC_GLOBAL_SETTING_TOASTS_ENABLED",
        u32::from(!enabled),
    )
}

#[cfg(not(windows))]
pub fn set_dnd(_enabled: bool) -> Result<(), String> {
    Err("not supported on this platform".to_string())
}

/// Read one REG_DWORD, or `None` when it is missing.
#[cfg(windows)]
fn registry_dword(path: &str, name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    let path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: NUL-terminated path, live out parameter, key closed below.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }
    let mut value_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut kind = 0u32;
    let mut data = [0u8; 4];
    let mut size = data.len() as u32;
    // SAFETY: buffers and their sizes describe the same arrays.
    let read = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_mut_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            data.as_mut_ptr(),
            &mut size,
        )
    };
    // SAFETY: key came from `RegOpenKeyExW`.
    unsafe { RegCloseKey(key) };
    if read != 0 || size < 4 {
        return None;
    }
    Some(u32::from_le_bytes(data))
}

/// Write one REG_DWORD, creating the value if it is missing.
#[cfg(windows)]
fn registry_write_dword(path: &str, name: &str, value: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegOpenKeyExW, RegSetValueExW,
    };

    let path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: as in `registry_dword`, with write access this time.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_SET_VALUE, &mut key) } != 0 {
        return Err("the notifications key is not writable".to_string());
    }
    let mut value_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = value.to_le_bytes();
    // SAFETY: the value name is NUL-terminated and the data slice matches its length.
    let written = unsafe {
        RegSetValueExW(
            key,
            value_name.as_mut_ptr(),
            0,
            windows_sys::Win32::System::Registry::REG_DWORD,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    // SAFETY: key came from `RegOpenKeyExW`.
    unsafe { RegCloseKey(key) };
    if written != 0 {
        return Err(format!("registry write failed: {written}"));
    }
    Ok(())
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

/// The default capture device's volume, from the reader's last pass.
fn microphone() -> Option<Audio> {
    use std::sync::atomic::Ordering;
    let _ = audio_thread();
    let percent = MIC_PERCENT.load(Ordering::Relaxed);
    if percent == AUDIO_UNKNOWN {
        return None;
    }
    Some(Audio {
        percent,
        muted: MIC_MUTED.load(Ordering::Relaxed),
    })
}

/// Set the default capture device's level, 0-100.
pub fn set_mic_volume(percent: u8) {
    let _ = audio_thread().send(AudioCmd::SetMic(percent));
}

/// Set the default capture device's mute.
pub fn set_mic_muted(muted: bool) {
    let _ = audio_thread().send(AudioCmd::MuteMic(muted));
}

/// Make one playback or capture endpoint the system default.
pub fn set_default_device(id: &str) {
    let _ = audio_thread().send(AudioCmd::SetDevice { id: id.to_string() });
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
    fn radio_failure_expires_and_cannot_follow_a_replacement() {
        let mut status = Status::default();
        let mut radio = RadioSwitch {
            kind: "wifi", name: "sample".into(), on: false,
            device_id: "first".into(), controllable: true,
        };
        status.radio_failures.push(RadioFailure {
            device_id: radio.device_id.clone(), wanted: true, at: std::time::Instant::now(),
        });
        assert!(status.radio_change_failed(&radio));
        assert!(!format!("{status:?}").contains("first"));
        assert!(!status.json().to_string().contains("first"));
        radio.on = true;
        assert!(!status.radio_change_failed(&radio));
        radio.on = false;
        radio.device_id = "replacement".into();
        assert!(!status.radio_change_failed(&radio));
        radio.device_id = "first".into();
        let failure = &status.radio_failures[0];
        assert!(!failure.matches(&radio, failure.at + std::time::Duration::from_secs(9)));
    }

    #[test]
    fn wifi_scan_dedupes_by_ssid_keeping_strongest_signal_first() {
        let net = |ssid: &str, signal: u8, connected: bool, known: bool| WifiNetwork {
            ssid: ssid.into(),
            signal,
            secure: true,
            known,
            connected,
            profile: String::new(),
        };
        let out = dedupe_wifi(vec![
            net("far", 20, false, false),
            net("home", 40, false, true),
            net("home", 85, false, true),
            net("phone", 90, true, true),
        ]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].ssid, "phone");
        assert_eq!(out[1].ssid, "home");
        assert_eq!(out[1].signal, 85);
        assert_eq!(out[2].ssid, "far");
    }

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
                    ssid: Some("HOME-5G".to_string()),
                    connected: true,
                    link_up: true,
                },
                NetworkAdapter {
                    name: "Ethernet".to_string(),
                    kind: "ethernet",
                    ssid: None,
                    connected: false,
                    link_up: false,
                },
            ],
            bluetooth_devices: vec![BluetoothDevice {
                class: 0x0418, name: "Surface Headphones".into(), connected: true, paired: true,
            }],
            ..Default::default()
        };
        let json = status.json();
        assert_eq!(json["networks"][0]["name"], serde_json::json!("Wi-Fi"));
        assert_eq!(json["networks"][0]["kind"], serde_json::json!("wifi"));
        assert_eq!(json["networks"][1]["kind"], serde_json::json!("ethernet"));
        // A wired adapter has no SSID, and the page draws no "network" line for it
        // rather than an empty one: "Wi-Fi, HOME-5G" and "Ethernet" are different
        // kinds of answer, not the same row with a missing field.
        assert_eq!(json["networks"][0]["ssid"], serde_json::json!("HOME-5G"));
        assert!(json["networks"][1]["ssid"].is_null());
        // The page groups on this: present is not the same as carrying traffic.
        assert_eq!(json["networks"][0]["connected"], serde_json::json!(true));
        assert_eq!(json["networks"][1]["connected"], serde_json::json!(false));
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
