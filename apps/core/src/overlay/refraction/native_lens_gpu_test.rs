// No HWND, desktop duplication, clipboard, screenshots, user files or display.
// Run the production crop, palette and bar shader against a generated texture.
use super::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::D3D11CreateDevice;

fn warp() -> Gpu {
    let (mut dev, mut ctx) = (None, None);
    let mut level = D3D_FEATURE_LEVEL_11_0;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            Some(&mut level),
            Some(&mut ctx),
        )
        .expect("Windows software D3D11 device");
    }
    Gpu {
        device: dev.unwrap(),
        context: ctx.unwrap(),
        feature_level: level,
        adapter_luid: None,
    }
}

fn paint(gpu: &Gpu, h: u32, dpi: u32, outside: u8, phase: u32) -> (Palette, Vec<u8>) {
    let (w, x0, y0) = (192u32, 13u32, 9u32);
    let (dw, dh) = (w + 2 * x0, h + 2 * y0);
    let input = frame_texture(
        &gpu.device,
        dw,
        dh,
        D3D11_USAGE_DEFAULT,
        D3D11_BIND_SHADER_RESOURCE.0 as _,
        0,
    )
    .unwrap();
    let mut pixels = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            let colour = if (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y) {
                if ((x - x0 + phase) / 16 + (y - y0) / 10) % 2 == 0 {
                    220
                } else {
                    30
                }
            } else {
                outside
            };
            let i = ((y * dw + x) * 4) as usize;
            pixels[i..i + 4].copy_from_slice(&[colour, colour, colour, 255]);
        }
    }
    unsafe {
        gpu.context
            .UpdateSubresource(&input, 0, None, pixels.as_ptr() as _, dw * 4, 0);
    }
    let output = frame_texture(
        &gpu.device,
        w,
        h,
        D3D11_USAGE_DEFAULT,
        D3D11_BIND_RENDER_TARGET.0 as _,
        0,
    )
    .unwrap();
    let read = frame_texture(
        &gpu.device,
        w,
        h,
        D3D11_USAGE_STAGING,
        0,
        D3D11_CPU_ACCESS_READ.0 as _,
    )
    .unwrap();
    let mut painter = Painter::new(gpu, (w, h)).unwrap();
    let palette = painter
        .draw(&input, (x0, y0), (w, h), dpi, &output)
        .unwrap();
    let mut result = Vec::with_capacity((w * h * 4) as usize);
    unsafe {
        gpu.context.CopyResource(&read, &output);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.context
            .Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        for row in 0..h {
            result.extend_from_slice(std::slice::from_raw_parts(
                mapped
                    .pData
                    .cast::<u8>()
                    .add((row * mapped.RowPitch) as usize),
                (w * 4) as usize,
            ));
        }
        gpu.context.Unmap(&read, 0);
    }
    (palette, result)
}

#[test]
fn real_lens_responds_to_the_fixture_but_cannot_read_outside_its_reserved_band() {
    let gpu = warp();
    for (dpi, height) in [(96, 30), (120, 38), (144, 45)] {
        let (ink, a) = paint(&gpu, height, dpi, 0, 0);
        let (ink_outside, b) = paint(&gpu, height, dpi, 255, 0);
        assert_eq!(
            (ink, &a),
            (ink_outside, &b),
            "padding, neighbouring window or popup changed {dpi} DPI pixels"
        );
        let (_, changed) = paint(&gpu, height, dpi, 0, 16);
        let delta = a
            .chunks_exact(4)
            .zip(changed.chunks_exact(4))
            .filter(|(a, b)| a[0].abs_diff(b[0]) > 15)
            .count();
        assert!(
            delta > (192 * height / 4) as usize,
            "a flat/transparent/frozen surface is not a lens"
        );
        let mid = ((height / 2 * 192 + 96) * 4) as usize;
        assert!(a[mid + 3] > 245, "missing centre pixels");
        let rim = glass_ps::Look::bar([0.; 4]);
        assert!(rim.depth > 0. && rim.dispersion > 0. && rim.zoom > 1.);
    }
}
