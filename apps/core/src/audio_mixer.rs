//! Per-application volume, and the output devices a machine offers.
//!
//! Core Audio only, and only the parts the strip needs: the session mixer Windows
//! shows under "App volume and device preferences", and the list of render endpoints
//! with the active one marked.
//!
//! Default-device changes reuse the existing Windows policy adapter. Resolve
//! the current and requested endpoint on the worker, surface failures, and
//! leave Windows Sound settings available if this OS build refuses a change.

pub(crate) mod checked;
pub(crate) mod intent;

use windows::core::Interface;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl, IAudioSessionControl2, IAudioSessionEnumerator,
    IAudioSessionManager2, IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE, EDataFlow, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ,
};

/// One application's level in the mixer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AppVolume {
    /// The session's instance identifier: stable for the life of the session, and what
    /// a slider sends back, because two instances of the same app are two rows.
    pub id: String,
    pub name: String,
    pub percent: u8,
    pub muted: bool,
}

/// One audio endpoint, playback or capture.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub active: bool,
}

/// The default render endpoint.
fn default_render() -> Option<IMMDevice> {
    crate::media::ensure_com();
    // SAFETY: COM is initialized by `ensure_com`; every interface is a live COM
    // reference for the duration of the call.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()
    }
}

/// The process behind a session, as a name a person recognises.
///
/// The session's own display name is often an empty string or an AppUserModelId, so the
/// executable's stem is the dependable answer - "chrome", not "Google Chrome".
fn process_name(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed below; the buffer and its length describe the same
    // array and the call writes at most that many units.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 512];
        let mut len = buffer.len() as u32;
        let queried = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        queried.ok()?;
        let path = String::from_utf16_lossy(&buffer[..len as usize]);
        let stem = std::path::Path::new(&path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())?;
        if stem.is_empty() {
            None
        } else {
            Some(stem)
        }
    }
}

/// Read a wide string the API allocated with `CoTaskMemAlloc`.
fn take_wide(ptr: windows::core::PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: the pointer comes from a COM getter that allocated it with the task
    // allocator; it is read once and freed here.
    let text = unsafe { ptr.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(ptr.0 as *const _)) };
    text
}

/// Every session on the default output, sorted by name.
///
/// System sounds are skipped: Windows' own beeps are not a program the user would
/// choose a level for, and a row called "System Sounds" in a strip panel is noise.
pub fn sessions() -> Vec<AppVolume> {
    let Some(device) = default_render() else {
        return Vec::new();
    };

    // SAFETY: all interfaces below come from the active endpoint and live for the call.
    unsafe {
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return Vec::new();
        };
        let Ok(list) = manager.GetSessionEnumerator() else {
            return Vec::new();
        };
        let Ok(count) = list.GetCount() else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for index in 0..count {
            let Ok(control) = list.GetSession(index) else {
                continue;
            };
            let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if control.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
                continue;
            }
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let id = match control.GetSessionInstanceIdentifier() {
                Ok(identifier) => take_wide(identifier),
                Err(_) => continue,
            };
            if id.is_empty() {
                continue;
            }
            let name = control
                .GetProcessId()
                .ok()
                .and_then(process_name)
                .unwrap_or_else(|| "Unknown".to_string());
            // A session may disappear mid-scan. A failed read is not a
            // zero-volume, unmuted control that the user can safely act on.
            let (Ok(level), Ok(mute)) = (volume.GetMasterVolume(), volume.GetMute()) else {
                continue;
            };
            let percent = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
            let muted = mute.as_bool();
            out.push(AppVolume {
                id,
                name,
                percent,
                muted,
            });
        }
        out.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
        out.dedup_by(|left, right| left.id == right.id);
        out
    }
}

/// Whether any application holds an active capture session on an active
/// microphone endpoint.
///
/// Newer Windows 11 builds (26200+) stopped writing the microphone's
/// CapabilityAccessManager usage times, so the registry no longer reflects a
/// live capture. The Core Audio session list is the same live signal Windows
/// uses to draw the taskbar microphone indicator. Inactive sessions kept by
/// idle apps are ignored; only `AudioSessionStateActive` counts.
pub fn microphone_in_use() -> bool {
    crate::media::ensure_com();
    // SAFETY: COM is initialized above; every interface is live for this call.
    unsafe {
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return false;
        };
        let Ok(devices) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else {
            return false;
        };
        let Ok(device_count) = devices.GetCount() else {
            return false;
        };
        for device_index in 0..device_count {
            let Ok(device) = devices.Item(device_index) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(list) = manager.GetSessionEnumerator() else {
                continue;
            };
            let Ok(session_count) = list.GetCount() else {
                continue;
            };
            for session_index in 0..session_count {
                let Ok(control) = list.GetSession(session_index) else {
                    continue;
                };
                let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if control.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
                    continue;
                }
                let Ok(base) = control.cast::<IAudioSessionControl>() else {
                    continue;
                };
                if base
                    .GetState()
                    .is_ok_and(|state| state == AudioSessionStateActive)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Set one session's level, 0-100, matching by instance identifier.
pub fn set_session_volume(id: &str, percent: u8) -> Result<(), String> {
    let device = default_render().ok_or("no audio endpoint")?;
    apply_session(&device, id, intent::Change::Level(percent))
}

fn apply_session(device: &IMMDevice, id: &str, change: intent::Change) -> Result<(), String> {
    // SAFETY: as in `sessions`.
    unsafe {
        let manager: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("session manager: {e}"))?;
        let list: IAudioSessionEnumerator = manager
            .GetSessionEnumerator()
            .map_err(|e| format!("sessions: {e}"))?;
        let count = list.GetCount().map_err(|e| format!("sessions: {e}"))?;

        for index in 0..count {
            let Ok(control) = list.GetSession(index) else {
                continue;
            };
            let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(identifier) = control.GetSessionInstanceIdentifier() else {
                continue;
            };
            let this_id = take_wide(identifier);
            if this_id != id {
                continue;
            }
            let volume: ISimpleAudioVolume = control
                .cast()
                .map_err(|e| format!("session volume: {e}"))?;
            return intent::apply(&checked::Session(volume), change);
        }
    }
    // A session can end between the read and the drag: that is not an error worth a
    // warning, the row is simply gone.
    Err("that session is no longer running".to_string())
}

/// The playback endpoints, active first.
pub fn devices() -> Vec<AudioDevice> {
    devices_for(eRender)
}

/// The capture endpoints, active first.
pub fn input_devices() -> Vec<AudioDevice> {
    devices_for(eCapture)
}

fn devices_for(flow: EDataFlow) -> Vec<AudioDevice> {
    crate::media::ensure_com();
    // SAFETY: COM is initialized by `ensure_com`.
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let active_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .map(|device| device.GetId().map(take_wide).unwrap_or_default())
            .unwrap_or_default();

        let Ok(collection): Result<IMMDeviceCollection, _> =
            enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
        else {
            return Vec::new();
        };
        let Ok(count) = collection.GetCount() else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for index in 0..count {
            let Ok(device) = collection.Item(index) else {
                continue;
            };
            let id = device.GetId().map(take_wide).unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let name = friendly_name(&device).unwrap_or_else(|| "Audio device".to_string());
            out.push(AudioDevice {
                active: id == active_id,
                id,
                name,
            });
        }
        out.sort_by_key(|device| !device.active);
        out
    }
}

/// Make `device_id` the system default for its own data flow.
///
/// `shortcut: IPolicyConfig is undocumented. It has kept its shape from Vista
/// through Windows 11 and every third-party mixer uses it, but Microsoft owes it
/// nothing - the caller keeps a fallback that opens Windows' own sound page, and
/// this is worth replacing the day a public API appears.`
///
/// Runs on the audio worker, which owns the COM apartment; the ID already names
/// whether the endpoint is playback or capture, so there is no flow argument.
pub fn set_default_device(device_id: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

    if device_id.is_empty() {
        return Err("empty device id".to_string());
    }

    // The private interface every mixer uses. Its vtable is mostly unused here:
    // only SetDefaultEndpoint (slot 13: three IUnknown methods plus ten before
    // it) and Release are called.
    #[repr(C)]
    struct PolicyConfigVtbl {
        query_interface: *const core::ffi::c_void,
        add_ref: *const core::ffi::c_void,
        release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
        get_mix_format: *const core::ffi::c_void,
        get_device_format: *const core::ffi::c_void,
        reset_device_format: *const core::ffi::c_void,
        set_device_format: *const core::ffi::c_void,
        get_processing_period: *const core::ffi::c_void,
        set_processing_period: *const core::ffi::c_void,
        get_share_mode: *const core::ffi::c_void,
        set_share_mode: *const core::ffi::c_void,
        get_property_value: *const core::ffi::c_void,
        set_property_value: *const core::ffi::c_void,
        set_default_endpoint:
            unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, i32) -> i32,
        set_endpoint_visibility: *const core::ffi::c_void,
    }

    crate::media::ensure_com();
    let mut config: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: COM is initialized on this worker; the GUIDs are the interface's
    // established identity and `config` is a live out pointer.
    let opened = unsafe {
        CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IPOLICY_CONFIG,
            &mut config,
        )
    };
    if opened < 0 || config.is_null() {
        return Err(format!("no policy config (0x{opened:08x})"));
    }

    let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `config` is a live interface pointer; its first word is the vtable,
    // and the slot read is the one described above.
    let refused = unsafe {
        let vtbl = *(config as *mut *const PolicyConfigVtbl);
        let set = (*vtbl).set_default_endpoint;
        let release = (*vtbl).release;
        // Windows keeps three roles - console, multimedia, communications - and a
        // device is only "the default" for all of them if all three move.
        let mut refused = 0;
        for role in 0..3 {
            let hr = set(config, wide.as_ptr(), role);
            if hr < 0 {
                refused = hr;
            }
        }
        release(config);
        refused
    };
    if refused < 0 {
        return Err(format!("the policy config refused (0x{refused:08x})"));
    }
    Ok(())
}

/// A device's friendly name, from its property store.
fn friendly_name(device: &IMMDevice) -> Option<String> {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;

    // SAFETY: the store and the value are COM objects owned by this call.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        // VT_LPWSTR through the variant's unions: there is no accessor in this binding
        // for a `PROPVARIANT`, and the pointer is valid for the life of `value`.
        let pointer = value.Anonymous.Anonymous.Anonymous.pwszVal;
        if pointer.is_null() {
            return None;
        }
        let text = pointer.to_string().ok()?;
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

// IPolicyConfigWin7 (Win7–8 and Windows 10 RS1 onward), matching
// the ten methods ahead of SetDefaultEndpoint above. Keep the canonical
// GUID spelling to avoid byte-order errors in hand-written fields.
const CLSID_POLICY_CONFIG_CLIENT: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);
const IID_IPOLICY_CONFIG: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0xF8679F50_850A_41CF_9C72_430F290290C8);

// Probe the same interface on Windows CI even without playback hardware.
// Never select a device or change a role during the test.
#[test]
fn gpui_audio_policy_interface_opens_without_mutating_devices() {
    crate::media::ensure_com();
    let mut raw = std::ptr::null_mut();
    // SAFETY: as in set_default_device. The owned COM reference is dropped
    // via its IUnknown prefix, without calling any policy methods.
    unsafe {
        let hr = windows_sys::Win32::System::Com::CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            std::ptr::null_mut(),
            windows_sys::Win32::System::Com::CLSCTX_ALL,
            &IID_IPOLICY_CONFIG,
            &mut raw,
        );
        assert!(hr >= 0 && !raw.is_null(), "IPolicyConfig: 0x{hr:08x}");
        drop(windows::core::IUnknown::from_raw(raw));
    }
}
