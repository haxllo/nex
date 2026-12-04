//! Per-application volume, and the output devices a machine offers.
//!
//! Core Audio only, and only the parts the strip needs: the session mixer Windows
//! shows under "App volume and device preferences", and the list of render endpoints
//! with the active one marked.
//!
//! **Switching the default output device is not here on purpose.** Windows has no
//! public API for it - the only route is `IPolicyConfig`, an undocumented interface
//! that has changed shape between releases and is what third-party mixer apps hook.
//! Shipping a button that called it would break silently on the next Windows build, so
//! the panel lists the devices, marks the active one, and hands switching to the page
//! that owns it. Saying so is better than a control that works until it does not.

use windows::core::Interface;
use windows::Win32::Media::Audio::{
    IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator, IAudioSessionControl2,
    IAudioSessionEnumerator, IAudioSessionManager2, ISimpleAudioVolume, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE, eConsole, eRender,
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

/// One output device.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OutputDevice {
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
            let percent = volume
                .GetMasterVolume()
                .map(|level| (level.clamp(0.0, 1.0) * 100.0).round() as u8)
                .unwrap_or(0);
            let muted = volume.GetMute().map(|muted| muted.as_bool()).unwrap_or(false);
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

/// Set one session's level, 0-100, matching by instance identifier.
pub fn set_session_volume(id: &str, percent: u8) -> Result<(), String> {
    let device = default_render().ok_or("no audio endpoint")?;
    let level = percent.min(100) as f32 / 100.0;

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
            // Unmuting on a level change is what every mixer does: dragging a slider on
            // a muted row and hearing nothing reads as a broken slider.
            if volume.GetMute().map(|muted| muted.as_bool()).unwrap_or(false) {
                let _ = volume.SetMute(false, std::ptr::null());
            }
            volume
                .SetMasterVolume(level, std::ptr::null())
                .map_err(|e| format!("set volume: {e}"))?;
            return Ok(());
        }
    }
    // A session can end between the read and the drag: that is not an error worth a
    // warning, the row is simply gone.
    Err("that session is no longer running".to_string())
}

/// The output devices, active first.
pub fn devices() -> Vec<OutputDevice> {
    crate::media::ensure_com();
    // SAFETY: COM is initialized by `ensure_com`.
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let Ok(active) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return Vec::new();
        };
        let active_id = active.GetId().map(take_wide).unwrap_or_default();

        let Ok(collection): Result<IMMDeviceCollection, _> =
            enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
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
            let name = friendly_name(&device).unwrap_or_else(|| "Output device".to_string());
            out.push(OutputDevice {
                active: id == active_id,
                id,
                name,
            });
        }
        out.sort_by_key(|device| !device.active);
        out
    }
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
