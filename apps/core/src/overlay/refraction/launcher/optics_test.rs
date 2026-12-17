//! Run the production launcher shader on D3D11's software rasterizer.
//! No HWND, capture session, desktop input, or WGC permission is involved.
use super::{BLUR_PAD, CORNER_RADIUS, PanelBackground, glass_ps, launcher_look};
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0},
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
};

fn texture(
    device: &ID3D11Device,
    desc: D3D11_TEXTURE2D_DESC,
    pixels: Option<&[[u8; 4]]>,
) -> ID3D11Texture2D {
    let data = pixels.map(|p| {
        assert_eq!(p.len(), (desc.Width * desc.Height) as usize);
        D3D11_SUBRESOURCE_DATA {
            pSysMem: p.as_ptr().cast(),
            SysMemPitch: desc.Width * 4,
            SysMemSlicePitch: 0,
        }
    });
    let mut output = None;
    unsafe {
        device.CreateTexture2D(&desc, data.as_ref().map(std::ptr::from_ref), Some(&mut output))
    }.unwrap();
    output.unwrap()
}

#[test]
fn gpui_untinted_launcher_lens_bends_stripes_but_preserves_center_and_corners() {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None, D3D_DRIVER_TYPE_WARP, HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context),
        )
    }.unwrap();
    let (device, context) = (device.unwrap(), context.unwrap());
    let shader = glass_ps::GlassPs::new(&device, &context).unwrap();
    let lens = launcher_look(PanelBackground::Glass).unwrap();
    const CENTER: [u8; 4] = [33, 112, 198, 255]; // synthetic BGRA, not gray

    for (scale, height) in [(1_f32, 64), (1.25, 64), (1.5, 64), (1.5, 418)] {
        let (w, h) = ((784. * scale) as u32, (height as f32 * scale) as u32);
        let (sw, sh) = (w + 2 * BLUR_PAD, h + 2 * BLUR_PAD);
        let base = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            ..Default::default()
        };
        let stripes: Vec<_> = (0..sw * sh).map(|i| {
            let x = (i % sw).saturating_sub(BLUR_PAD) as f32 / scale;
            if x > 80. { CENTER }
            else if (x / 10.) as u32 % 2 == 0 { [5, 5, 5, 255] }
            else { [248, 248, 248, 255] }
        }).collect();
        let source = texture(&device, D3D11_TEXTURE2D_DESC {
            Width: sw, Height: sh, ..base
        }, Some(&stripes));
        let output = texture(&device, D3D11_TEXTURE2D_DESC {
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as _, ..base
        }, None);
        let readback = texture(&device, D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _, ..base
        }, None);
        let mut target = None;
        unsafe { device.CreateRenderTargetView(&output, None, Some(&mut target)) }.unwrap();
        let target = target.unwrap();
        let draw = |look: &glass_ps::Look| {
            shader.draw(&source, None, (sw, sh), (w, h), (w, h), 0, BLUR_PAD,
                CORNER_RADIUS, scale, look, &target).unwrap();
            shader.unbind();
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                context.CopyResource(&readback, &output);
                context.Map(&readback, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
                // Read only our generated texture, respecting D3D row padding.
                // Both samples lie inside the mapped image. Copy before unmap.
                let bytes = mapped.pData.cast::<u8>();
                let corner = *bytes.add(3);
                let middle = bytes.add((h / 2 * mapped.RowPitch) as usize);
                let row = std::slice::from_raw_parts(middle.cast::<[u8; 4]>(), w as usize).to_vec();
                context.Unmap(&readback, 0);
                (corner, row)
            }
        };
        let (corner, bent) = draw(&lens);
        // Keep exactly the same blur, rim lighting and mask in the control.
        let (_, flat) = draw(&glass_ps::Look { depth: 0., ..lens });
        assert_eq!(corner, 0, "square backing at {scale}x");
        let center = bent[w as usize / 2];
        assert_eq!(center[3], 255);
        for (actual, expected) in center.into_iter().zip(CENTER) {
            assert!(actual.abs_diff(expected) <= 2, "tinted center at {scale}x: {center:?}");
        }
        let shoulder = (lens.max_bezel * scale) as usize;
        let delta = (0..shoulder).map(|x| bent[x][0].abs_diff(flat[x][0])).max().unwrap();
        assert!(delta > 15, "no measurable refraction at {scale}x, {height} DIP: {delta}");
        eprintln!("synthetic {scale}x {height} DIP: corner alpha={corner} BGRA={center:?} peak bend delta={delta}");
        assert_eq!(bent[w as usize / 2], flat[w as usize / 2]);
    }
}
