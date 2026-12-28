//! The private player process owns one HWND, one decoder and no other Nex
//! services. The UI owns the other end of stdin. EOF also covers a UI crash.
use super::{Kind, desktop::Desktop, inspect};
use std::{
    io::{BufRead, Read, Write},
    path::Path,
};
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::*, UI::WindowsAndMessaging::*},
    core::{BSTR, Error, Interface, Result, implement},
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

const EVENT: u32 = WM_APP + 1;

struct Timer(usize);

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(None, self.0);
        }
    }
}

#[implement(IMFMediaEngineNotify)]
struct Notify(u32);

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        if matches!(
            MF_MEDIA_ENGINE_EVENT(event as i32),
            MF_MEDIA_ENGINE_EVENT_ERROR
                | MF_MEDIA_ENGINE_EVENT_PLAYING
                | MF_MEDIA_ENGINE_EVENT_RESOURCELOST
        ) {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                    self.0,
                    EVENT,
                    event as usize,
                    0,
                );
            }
        }
        Ok(())
    }
}

fn crop(video: (u32, u32), surface: (i32, i32)) -> MFVideoNormalizedRect {
    let ratio = (surface.0 as f32 * video.1 as f32) / (surface.1 as f32 * video.0 as f32);
    let x = (1.0 - ratio.min(1.0)) * 0.5;
    let y = (1.0 - ratio.recip().min(1.0)) * 0.5;
    MFVideoNormalizedRect {
        left: x,
        right: 1. - x,
        top: y,
        bottom: 1. - y,
    }
}

fn play(d: &Desktop, url: &url::Url, probe: bool) -> Result<()> {
    unsafe {
        let factory: IMFMediaEngineClassFactory =
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let callback: IMFMediaEngineNotify = Notify(GetCurrentThreadId()).into();
        let mut attr = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.ok_or_else(Error::from_win32)?;
        attr.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &callback)?;
        attr.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, d.window.0 as u64)?;
        let engine = factory.CreateInstance(MF_MEDIA_ENGINE_FORCEMUTE.0 as u32, &attr)?;
        let result = pump(d, &engine, url, probe);
        let _ = engine.Shutdown();
        result
    }
}

fn pump(d: &Desktop, engine: &IMFMediaEngine, url: &url::Url, probe: bool) -> Result<()> {
    unsafe {
        engine.SetLoop(true)?;
        engine.SetMuted(true)?;
        engine.SetSource(&BSTR::from(url.as_str()))?;
        engine.Play()?;
        let timer = SetTimer(None, 0, 1000, None);
        if timer == 0 {
            return Err(Error::from_win32());
        }
        let timer = Timer(timer);
        let mut ready = false;
        let mut paused = false;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.hwnd.is_invalid() && msg.message == EVENT {
                if MF_MEDIA_ENGINE_EVENT(msg.wParam.0 as i32) != MF_MEDIA_ENGINE_EVENT_PLAYING {
                    return Err(Error::from_win32());
                }
                if !ready {
                    let (mut w, mut h) = (0, 0);
                    engine.GetNativeVideoSize(Some(&mut w), Some(&mut h))?;
                    if w == 0 || h == 0 || !d.valid() {
                        return Err(Error::from_win32());
                    }
                    let rect = crop((w, h), (d.bounds.right, d.bounds.bottom));
                    engine.cast::<IMFMediaEngineEx>()?.UpdateVideoStream(Some(&rect), Some(&d.bounds), None)?;
                    d.show()?;
                    ready = true;
                    let _ = writeln!(std::io::stdout(), "ready");
                    if probe {
                        break;
                    }
                }
            } else if msg.hwnd.is_invalid() && msg.message == WM_TIMER && msg.wParam.0 == timer.0 {
                if !d.valid() {
                    break;
                }
                let pause = d.pause();
                if ready && paused != pause {
                    if pause {
                        engine.Pause()?;
                    } else {
                        engine.Play()?;
                    }
                    paused = pause;
                }
            } else {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}

pub fn run(probe: bool) {
    let mut path = String::new();
    if std::io::stdin()
        .lock()
        .take(131072)
        .read_line(&mut path)
        .is_err()
        || !path.ends_with('\n')
    {
        return;
    }
    let path = Path::new(path.trim_end_matches(['\n', '\r']));
    if !path.is_absolute() || !matches!(inspect(path), Ok(Kind::Mp4 | Kind::Webm)) {
        return;
    }
    let Ok(url) = url::Url::from_file_path(path) else {
        return;
    };
    let tid = unsafe { GetCurrentThreadId() };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return;
        }
        let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
    }
    std::thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0]);
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(tid, WM_QUIT, 0, 0);
        }
        // Also cover a stalled codec or a dead Explorer during shutdown.
        std::thread::sleep(std::time::Duration::from_secs(2));
        std::process::exit(0);
    });
    unsafe {
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() {
            if let Some(d) = Desktop::create(probe) {
                if play(&d, &url, probe).is_err() {
                    let _ = writeln!(std::io::stdout(), "Windows could not play this video.");
                }
            } else {
                let _ = writeln!(
                    std::io::stdout(),
                    "No compatible Explorer background layer."
                );
            }
            let _ = MFShutdown();
        }
        CoUninitialize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_does_not_distort_or_crop_the_short_axis() {
        let wide = crop((1920, 1080), (1080, 1080));
        assert_eq!(
            (wide.left, wide.right, wide.top, wide.bottom),
            (0.21875, 0.78125, 0., 1.)
        );
        let tall = crop((1080, 1920), (1080, 1080));
        assert_eq!(
            (tall.left, tall.right, tall.top, tall.bottom),
            (0., 1., 0.21875, 0.78125)
        );
    }
}
