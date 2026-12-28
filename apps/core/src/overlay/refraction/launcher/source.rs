//! Windows Graphics Capture only. Never substitute a cursor-baked mirror.
//! Respect OS border policy, accept only matching source-sized BGRA,
//! and release the pool/session on hide, unsupported state or display loss.
use super::Gpu;
use crossbeam_channel::{Receiver, bounded};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{E_FAIL, E_NOTIMPL},
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D},
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
            Gdi::HMONITOR,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
    },
    core::{Error, Interface, Result, factory},
};

use crate::overlay::refraction::external::Rect;
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONULL, MonitorFromWindow},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::overlay::refraction) struct Display {
    pub(in crate::overlay::refraction) monitor: isize,
    pub(in crate::overlay::refraction) rect: Rect,
}

impl Display {
    pub(in crate::overlay::refraction) fn measure(hwnd: isize) -> Option<Self> {
        let monitor = unsafe { MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONULL) };
        if monitor.is_null() { return None; }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 { return None; }
        let RECT { left: l, top: t, right: r, bottom: b } = info.rcMonitor;
        let rect = Rect { l, t, r, b };
        rect.size()?;
        Some(Self { monitor: monitor as isize, rect })
    }

    /// Work area of the same monitor in its physical pixels: the monitor
    /// rectangle less the taskbar and any reserved AppBar strip.
    pub(in crate::overlay::refraction) fn work(self) -> Option<Rect> {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(self.monitor as _, &mut info) } == 0 { return None; }
        let RECT { left: l, top: t, right: r, bottom: b } = info.rcWork;
        let rect = Rect { l, t, r, b };
        rect.size()?;
        Some(rect)
    }
}

pub(in crate::overlay::refraction) struct Capture {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    display: (u32, u32),
    closed_token: i64,
    frames_token: i64,
    pub(in crate::overlay::refraction) closed: Receiver<()>,
    pub(in crate::overlay::refraction) frames: Receiver<()>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.frames_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Capture {
    pub(in crate::overlay::refraction) fn for_display(
        gpu: &Gpu, monitor: isize, size: (u32, u32), eligible: impl Fn() -> bool,
    ) -> Result<Self> {
        if !eligible() { return Err(E_FAIL.into()); }
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(E_NOTIMPL.into());
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForMonitor(HMONITOR(monitor as _))? };
        Self::for_item(gpu, item, size, false, eligible)
    }

    // Share checked BGRA texture acquisition; callers own source selection and consent.
    pub(in crate::overlay::refraction) fn for_item(
        gpu: &Gpu, item: GraphicsCaptureItem, display: (u32, u32),
        only_this_window: bool, eligible: impl Fn() -> bool,
    ) -> Result<Self> {
        if !eligible() { return Err(E_FAIL.into()); }
        let size = item.Size()?;
        if (size.Width as u32, size.Height as u32) != display {
            return Err(Error::new(E_FAIL, format!(
                "capture item is {}x{}, but verified source bounds are {}x{}",
                size.Width, size.Height, display.0, display.1
            )));
        }
        let dxgi: IDXGIDevice = gpu.device.cast()?;
        let device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(false)?;
        if session.IsCursorCaptureEnabled()? {
            return Err(Error::new(E_FAIL, "cursor exclusion not accepted"));
        }
        if only_this_window {
            // An unsupported property is a hard refusal, not implicit consent to
            // include owned popups. This surface never falls back to a monitor item.
            session.SetIncludeSecondaryWindows(false).map_err(|e| {
                Error::new(e.code(), "Windows could not disable secondary-window capture")
            })?;
            if session.IncludeSecondaryWindows().map_err(|e| {
                Error::new(e.code(), "Windows could not verify secondary-window exclusion")
            })? {
                return Err(Error::new(E_FAIL, "secondary-window exclusion not accepted"));
            }
        }
        // The callbacks only wake the worker. Never queue textures or render
        // on a pool thread; out-of-order callbacks cannot revive an old show.
        let (gone, closed) = bounded(1);
        let (wake, frames) = bounded(1);
        let closed_token = item.Closed(&TypedEventHandler::new(move |_, _| {
            let _ = gone.try_send(());
            Ok(())
        }))?;
        let frames_token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = wake.try_send(());
            Ok(())
        }))?;
        let capture = Self {
            item,
            pool,
            session,
            display,
            closed_token,
            frames_token,
            closed,
            frames,
        };
        // The owner may have hidden or lost exclusion while the GPU/frame
        // pool was being allocated. Check again directly at the capture call.
        if !eligible() {
            return Err(Error::new(E_FAIL, "source no longer eligible before capture start"));
        }
        request_borderless(&capture.session);
        if !eligible() {
            return Err(Error::new(E_FAIL, "source changed during border permission request"));
        }
        capture.session.StartCapture()?;
        Ok(capture)
    }

    pub(in crate::overlay::refraction) fn acquire(&self) -> Result<Option<Direct3D11CaptureFrame>> {
        let mut latest = None;
        for _ in 0..2 {
            match self.pool.TryGetNextFrame() {
                // A successful null frame projects as Error::empty().
                Err(e) if e.code() == Error::empty().code() => break,
                Err(e) => return Err(e),
                Ok(frame) => {
                    if let Some(old) = latest.replace(frame) {
                        old.Close()?;
                    }
                }
            }
        }
        Ok(latest)
    }

    pub(in crate::overlay::refraction) fn texture(&self, frame: &Direct3D11CaptureFrame) -> Result<ID3D11Texture2D> {
        let content = frame.ContentSize()?;
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if (content.Width as u32, content.Height as u32) != self.display
            || (desc.Width, desc.Height) != self.display
            || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || desc.SampleDesc.Count != 1
        {
            return Err(Error::new(E_FAIL, "unexpected display size or format"));
        }
        Ok(texture)
    }
}

// This is separate from permission to capture. Only ask for an already
// authorized session. Never stall shutdown waiting for a prompt.
fn request_borderless(session: &GraphicsCaptureSession) {
    use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
    use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
    use windows_future::AsyncOperationCompletedHandler;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Apply an existing grant before StartCapture so reopening a menu
    // does not flash a border. The OS still checks each session.
    static GRANTED: AtomicBool = AtomicBool::new(false);

    if session.IsBorderRequired() != Ok(true) {
        return;
    }
    if GRANTED.load(Ordering::Acquire)
        && session.SetIsBorderRequired(false).is_ok()
        && session.IsBorderRequired() == Ok(false)
    {
        return;
    }
    let Ok(request) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
    else { return };
    let session = session.clone();
    let _ = request.SetCompleted(&AsyncOperationCompletedHandler::<AppCapabilityAccessStatus>::new(
        move |operation, _| {
            if let Some(operation) = operation.as_ref()
                && operation.GetResults() == Ok(AppCapabilityAccessStatus::Allowed)
            {
                GRANTED.store(true, Ordering::Release);
                // May already be closed. Windows has the final say even
                // when the property setter reports success.
                let _ = session.SetIsBorderRequired(false);
                if session.IsBorderRequired() == Ok(true) {
                    crate::logging::info("[gpui] Windows requires a capture border");
                }
            }
            Ok(())
        },
    ));
}
