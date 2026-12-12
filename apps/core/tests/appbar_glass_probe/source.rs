//! Backends have different policies. Do not infer one from the other, do not
//! request borderless WGC, and never open a replacement source on error.
use super::{Layout, gpu::Probe};
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{E_FAIL, E_NOTIMPL},
        Graphics::{Direct3D11::ID3D11Texture2D, Dxgi::*, Gdi::HMONITOR},
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
    },
    core::{Error, Interface, Result, factory},
};

pub(super) fn output_for(monitor: HMONITOR) -> Result<(IDXGIAdapter, IDXGIOutput1)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    for i in 0.. {
        let adapter = unsafe { factory.EnumAdapters(i)? };
        for j in 0.. {
            let output = match unsafe { adapter.EnumOutputs(j) } {
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                other => other?,
            };
            let desc = unsafe { output.GetDesc()? };
            if desc.Monitor == monitor && desc.AttachedToDesktop.as_bool() {
                if desc.Rotation != Common::DXGI_MODE_ROTATION_IDENTITY {
                    return Err(Error::new(E_NOTIMPL, "rotated display"));
                }
                return Ok((adapter, output.cast()?));
            }
        }
    }
    Err(E_FAIL.into())
}

pub(super) enum Source {
    Duplication(IDXGIOutputDuplication),
    Capture(GraphicsCaptureSession, Direct3D11CaptureFramePool),
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Self::Capture(session, pool) = self {
            let _ = session.Close();
            let _ = pool.Close();
        }
    }
}

impl Source {
    pub(super) fn duplication(probe: &Probe, output: &IDXGIOutput1) -> Result<Self> {
        let dup = unsafe { output.DuplicateOutput(&probe.device)? };
        Ok(Self::Duplication(dup))
    }

    pub(super) fn capture(probe: &Probe, monitor: HMONITOR, layout: Layout) -> Result<Self> {
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(E_NOTIMPL.into());
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor)? };
        let size = item.Size()?;
        if (size.Width as u32, size.Height as u32) != (layout.width, layout.height) {
            return Err(E_FAIL.into());
        }
        let dxgi: IDXGIDevice = probe.device.cast()?;
        let device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        session.StartCapture()?;
        Ok(Self::Capture(session, pool))
    }

    pub(super) fn sample(&self, probe: &Probe, layout: Layout) -> Result<Option<u32>> {
        match self {
            Self::Duplication(dup) => {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                match unsafe { dup.AcquireNextFrame(16, &mut info, &mut resource) } {
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                    result => result?,
                }
                let sample = (|| {
                    if info.ProtectedContentMaskedOut.as_bool() {
                        eprintln!("DXGI reported protected content; not sampling this frame");
                        return Err(E_FAIL.into());
                    }
                    if info.LastPresentTime == 0 {
                        return Ok(None); // mouse-only update
                    }
                    let texture = resource.ok_or_else(|| Error::from(E_FAIL))?.cast()?;
                    probe.read(layout, &texture).map(Some)
                })();
                unsafe { dup.ReleaseFrame()? };
                sample
            }
            Self::Capture(_, pool) => {
                let frame = match pool.TryGetNextFrame() {
                    // windows-rs projects a successful null frame as Error::empty().
                    Err(e) if e.code() == Error::empty().code() => return Ok(None),
                    result => result?,
                };
                let sample = (|| {
                    let size = frame.ContentSize()?;
                    if (size.Width as u32, size.Height as u32) != (layout.width, layout.height) {
                        return Err(E_FAIL.into());
                    }
                    let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                    let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
                    probe.read(layout, &texture).map(Some)
                })();
                frame.Close()?;
                sample
            }
        }
    }
}
