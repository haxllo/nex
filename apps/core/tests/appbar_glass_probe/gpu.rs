//! No desktop texture or colour buffer is CPU-readable. The sole staging
//! resource is a 1x1 R32_UINT with row classifications and the phase.
use super::*;
use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
                Fxc::D3DCompile,
            },
            Direct3D11::*,
            Dxgi::{Common::*, IDXGIAdapter},
        },
    },
    core::{Error, Result, s},
};

pub(super) struct Probe {
    pub device: ID3D11Device,
    context: ID3D11DeviceContext,
    samples: ID3D11Texture2D,
    output: ID3D11Texture2D,
    readback: ID3D11Texture2D,
}

fn texture(device: &ID3D11Device, desc: D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.ok_or_else(|| E_FAIL.into())
}

impl Probe {
    pub(super) fn new(adapter: Option<&IDXGIAdapter>) -> Result<Self> {
        let mut device = None;
        let mut context = None;
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_WARP
        };
        unsafe {
            D3D11CreateDevice(
                adapter,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.ok_or_else(|| Error::from(E_FAIL))?;
        let context = context.ok_or_else(|| Error::from(E_FAIL))?;
        let scalar = D3D11_TEXTURE2D_DESC {
            Width: 1,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32_UINT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        let samples = texture(
            &device,
            D3D11_TEXTURE2D_DESC {
                Width: COLS,
                Height: WITNESS + 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..scalar
            },
        )?;
        let output = texture(
            &device,
            D3D11_TEXTURE2D_DESC {
                BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                ..scalar
            },
        )?;
        let readback = texture(
            &device,
            D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..scalar
            },
        )?;
        // Dedicated context, not shared with the application or either producer.
        let code = include_bytes!("classify.hlsl");
        let (mut blob, mut shader, mut srv, mut uav) = (None, None, None, None);
        unsafe {
            D3DCompile(
                code.as_ptr().cast(),
                code.len(),
                None,
                None,
                None,
                s!("main"),
                s!("cs_5_0"),
                0,
                0,
                &mut blob,
                None,
            )?;
            let blob = blob.ok_or_else(|| Error::from(E_FAIL))?;
            let bytes =
                std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
            device.CreateComputeShader(bytes, None, Some(&mut shader))?;
            device.CreateShaderResourceView(&samples, None, Some(&mut srv))?;
            device.CreateUnorderedAccessView(&output, None, Some(&mut uav))?;
            context.CSSetShader(shader.as_ref(), None);
            context.CSSetShaderResources(0, Some(&[srv]));
            context.CSSetUnorderedAccessViews(0, 1, Some(&uav), None);
        }
        Ok(Self {
            device,
            context,
            samples,
            output,
            readback,
        })
    }

    pub(super) fn read(&self, layout: Layout, frame: &ID3D11Texture2D) -> Result<u32> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { frame.GetDesc(&mut desc) };
        if desc.Width != layout.width
            || desc.Height != layout.height
            || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || desc.SampleDesc.Count != 1
        {
            return Err(Error::new(
                E_FAIL,
                "unexpected size, format or multisampling",
            ));
        }
        let ctx = &self.context;
        unsafe {
            for row in 0..=WITNESS {
                for col in 0..COLS {
                    let (x, y) = layout.probe(row, col);
                    let region = D3D11_BOX {
                        left: x,
                        top: y,
                        right: x + 1,
                        bottom: y + 1,
                        front: 0,
                        back: 1,
                    };
                    ctx.CopySubresourceRegion(
                        &self.samples,
                        0,
                        col,
                        row,
                        0,
                        frame,
                        0,
                        Some(&region),
                    );
                }
            }
            ctx.Dispatch(1, 1, 1);
            ctx.CopyResource(&self.readback, &self.output);
            let mut mapping = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&mut mapping))?;
            let word = mapping.pData.cast::<u32>().read();
            ctx.Unmap(&self.readback, 0);
            Ok(word)
        }
    }
}

#[test]
fn warp_classifies_generated_frames_without_a_desktop() -> Result<()> {
    let probe = Probe::new(None)?;
    let layout = Layout::new(800, 300, 144).unwrap();
    let frame = texture(
        &probe.device,
        D3D11_TEXTURE2D_DESC {
            Width: layout.width,
            Height: layout.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        },
    )?;
    let check =
        |phase: u32, marks: [u32; 3], defect: Option<(u32, u32)>| -> Result<Option<Observation>> {
            let mut data = vec![[0u8; 4]; (layout.width * layout.height) as usize];
            for row in 0..=WITNESS {
                for col in 0..COLS {
                    let seed = marks[row as usize];
                    if seed > FRONT || defect == Some((row, col)) {
                        continue;
                    }
                    let (x, y) = layout.probe(row, col);
                    let [r, g, b] = colour(row, col, seed);
                    data[(y * layout.width + x) as usize] = [b, g, r, 255];
                }
            }
            unsafe {
                probe.context.UpdateSubresource(
                    &frame,
                    0,
                    None,
                    data.as_ptr().cast(),
                    layout.width * 4,
                    0,
                )
            };
            Ok(Observation::decode(phase, probe.read(layout, &frame)?))
        };
    for phase in 0..PHASES {
        let mark = if matches!(phase, 1 | 2) { phase } else { FRONT };
        assert_eq!(
            check(phase, [mark, mark, phase], None)?,
            Some(Observation::expected(phase))
        );
    }
    assert_eq!(check(2, [1, 1, 1], None)?, None); // prior frame
    assert_eq!(check(2, [1, 2, 2], None)?.unwrap().strip, Mark::Mixed); // frozen background
    assert_eq!(check(2, [2, FRONT, 2], None)?.unwrap().popup, Mark::Front);
    assert_eq!(check(2, [99, 99, 2], None)?.unwrap().strip, Mark::Black);
    assert_eq!(
        check(2, [2, 2, 2], Some((0, 7)))?.unwrap().strip,
        Mark::Mixed
    );
    assert_eq!(check(2, [2, 2, 2], Some((2, 0)))?, None);
    assert!(
        probe
            .read(Layout::new(640, 300, 144).unwrap(), &frame)
            .is_err()
    );
    Ok(())
}
