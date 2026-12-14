//! Windows Graphics Capture only. Never substitute a cursor-baked mirror.
//! Keep the OS capture indicator, accept only matching monitor-sized BGRA,
//! and release the pool/session on hide, unsupported state or display loss.
use super::{Gpu, Ticket, View};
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

pub(super) struct Capture {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    display: (u32, u32),
    closed_token: i64,
    frames_token: i64,
    pub(super) closed: Receiver<()>,
    pub(super) frames: Receiver<()>,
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
    pub(super) fn new(gpu: &Gpu, view: View, ticket: &Ticket) -> Result<Option<Self>> {
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(E_NOTIMPL.into());
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForMonitor(HMONITOR(view.monitor as _))? };
        let display = view.crop.display;
        let size = item.Size()?;
        if (size.Width as u32, size.Height as u32) != display {
            return Err(E_FAIL.into());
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
        // Pool creation can be slow. A hide, picker or style switch during
        // setup must not start a new monitor session for a stale placement.
        if !ticket.current() || !view.owner_visible() {
            return Ok(None);
        }
        capture.session.StartCapture()?;
        Ok(Some(capture))
    }

    pub(super) fn acquire(&self) -> Result<Option<Direct3D11CaptureFrame>> {
        // Never display a cursor-bearing feed, even if an accepted setting
        // is later lost. The OS capture indicator is intentionally untouched.
        if self.session.IsCursorCaptureEnabled()? {
            return Err(Error::new(E_FAIL, "cursor exclusion lost"));
        }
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

    pub(super) fn texture(&self, frame: &Direct3D11CaptureFrame) -> Result<ID3D11Texture2D> {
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
