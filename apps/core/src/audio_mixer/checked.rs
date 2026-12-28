//! Native mixer actions execute on the audio worker against the same observed
//! endpoint/session. No replacement-by-index or best-guess default device.
use super::{
    intent::{self, Change, Volume},
    *,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Flow {
    Output,
    Input,
}
impl Flow {
    fn windows(self) -> EDataFlow {
        match self {
            Self::Output => eRender,
            Self::Input => eCapture,
        }
    }
}
#[derive(Clone)]
pub(crate) enum Action {
    Endpoint {
        flow: Flow,
        default: String,
        change: Change,
    },
    Session {
        default: String,
        id: String,
        change: Change,
    },
    Select {
        flow: Flow,
        previous: String,
        requested: String,
    },
}
fn endpoint(flow: Flow, expected: &str) -> Result<IMMDevice, String> {
    if expected.is_empty() {
        return Err("no observed default audio device".into());
    }
    crate::media::ensure_com();
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|_| "audio devices unavailable")?;
        let d = e
            .GetDefaultAudioEndpoint(flow.windows(), eConsole)
            .map_err(|_| "default audio device unavailable")?;
        let id = d
            .GetId()
            .map(take_wide)
            .map_err(|_| "could not identify default device")?;
        if id != expected {
            return Err("default audio device changed".into());
        }
        Ok(d)
    }
}
struct Master(IAudioEndpointVolume);
impl Volume for Master {
    fn muted(&self) -> Result<bool, String> {
        unsafe { self.0.GetMute() }
            .map(|v| v.as_bool())
            .map_err(|_| "could not read endpoint mute".into())
    }
    fn set_mute(&self, on: bool) -> Result<(), String> {
        unsafe { self.0.SetMute(on, std::ptr::null()) }
            .map_err(|_| "endpoint refused mute change".into())
    }
    fn set_level(&self, n: u8) -> Result<(), String> {
        unsafe {
            self.0
                .SetMasterVolumeLevelScalar(f32::from(n) / 100., std::ptr::null())
        }
        .map_err(|_| "endpoint refused level".into())
    }
}
pub(super) struct Session(pub(super) ISimpleAudioVolume);
impl Volume for Session {
    fn muted(&self) -> Result<bool, String> {
        unsafe { self.0.GetMute() }
            .map(|v| v.as_bool())
            .map_err(|_| "could not read session mute".into())
    }
    fn set_mute(&self, on: bool) -> Result<(), String> {
        unsafe { self.0.SetMute(on, std::ptr::null()) }
            .map_err(|_| "session refused mute change".into())
    }
    fn set_level(&self, n: u8) -> Result<(), String> {
        unsafe {
            self.0
                .SetMasterVolume(f32::from(n) / 100., std::ptr::null())
        }
        .map_err(|_| "session refused level".into())
    }
}
pub(crate) fn apply(action: Action) -> Result<(), String> {
    match action {
        Action::Endpoint {
            flow,
            default,
            change,
        } => {
            let device = endpoint(flow, &default)?;
            let volume = unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|_| "endpoint is unavailable")?;
            intent::apply(&Master(volume), change)
        }
        Action::Session {
            default,
            id,
            change,
        } => {
            let device = endpoint(Flow::Output, &default)?;
            super::apply_session(&device, &id, change)
        }
        Action::Select {
            flow,
            previous,
            requested,
        } => {
            let _ = endpoint(flow, &previous)?;
            let list = devices_for(flow.windows());
            if list
                .iter()
                .filter(|dev| dev.id == requested && !dev.active)
                .count()
                != 1
                || list
                    .iter()
                    .filter(|dev| dev.active)
                    .map(|dev| dev.id.as_str())
                    .ne([previous.as_str()])
            {
                return Err("audio selection is no longer available".into());
            }
            // Existing host-owned policy route. Always name the validated ID,
            // never an ordinal or a label shared by two devices.
            set_default_device(&requested)
        }
    }
}
