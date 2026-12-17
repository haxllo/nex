//! Historical WebView versus native GPUI optics, on synthetic pixels only.
//! The production HLSL runs on D3D11 WARP. This test has no HWND, monitor,
//! capture source, desktop data, or Windows capture opt-in.
use super::{BLUR_PAD, CORNER_RADIUS, PanelBackground, glass_ps, launcher_look};
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0},
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
};

mod studio;

type Pixel = [u8; 4]; // premultiplied BGRA for rendered outputs
const COLOR: Pixel = [47, 112, 183, 255];

fn texture(
    device: &ID3D11Device,
    desc: D3D11_TEXTURE2D_DESC,
    pixels: Option<&[Pixel]>,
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

struct Image {
    pixels: Vec<Pixel>,
    size: (u32, u32),
}
impl Image {
    fn at(&self, x: u32, y: u32) -> Pixel {
        self.pixels[(y * self.size.0 + x) as usize]
    }
}

fn luma([b, g, r, _]: Pixel) -> f32 {
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.
}

// Settled pre-#706 adaptive wash. These are the original wash_at/ink_ramp
// equations and tile-contrast rule, evaluated on a 16x16 synthetic fixture,
// never on the user's desktop. No tint/ink probe is added to the live path.
fn webview_still(sample: Image) -> ([f32; 4], bool, u8) {
    assert_eq!(sample.size, (16, 16));
    const DARK: [f32; 3] = [12. / 255., 14. / 255., 20. / 255.];
    let wash = |l: f32| {
        let t = ((l - (0.55 - 0.18)) / (2. * 0.18)).clamp(0., 1.);
        let alpha = |v| 0.03 + (0.12 - 0.03) * v;
        [
            DARK[0] + (1. - DARK[0]) * t,
            DARK[1] + (1. - DARK[1]) * t,
            DARK[2] + (1. - DARK[2]) * t,
            alpha(1. - l) * (1. - t) + alpha(l) * t,
        ]
    };
    let surface = |l: f32| {
        let [r, g, b, a] = wash(l);
        l * (1. - a) + a * (0.2126 * r + 0.7152 * g + 0.0722 * b)
    };
    let ink = |l: f32| (((1. - (l - 0.46).abs() / 0.30).clamp(0., 1.) * 20.).round() as u8) * 5;
    let linear = |x: f32| {
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    let mut sorted: Vec<f32> = sample.pixels.iter().copied().map(luma).collect();
    sorted.sort_unstable_by(f32::total_cmp);
    let middle = sorted[128];
    let mut worst = [f32::INFINITY; 2]; // dark material/light text, light material/dark text
    for y in (0..16).step_by(4) {
        for x in (0..16).step_by(4) {
            let mut sum = 0.;
            for j in y..y + 4 {
                for i in x..x + 4 {
                    sum += luma(sample.at(i, j));
                }
            }
            let bg = surface(sum / 16.);
            let weight = ink(bg) as f32 / 100.;
            for (k, (low, high)) in [(237. / 255., 1.), (23. / 255., 0.)].into_iter().enumerate() {
                let fg = low + (high - low) * weight;
                let a = linear(bg);
                let b = linear(fg);
                worst[k] = worst[k].min((a.max(b) + 0.05) / (a.min(b) + 0.05));
            }
        }
    }
    // Historical dark starting polarity, settled by a 1.20× worst-case swap.
    (wash(middle), worst[1] > 1.20 * worst[0], ink(surface(middle)))
}

fn synthetic((w, h): (u32, u32), pad: u32, scale: f32) -> Image {
    let (sw, sh) = (w + 2 * pad, h + 2 * pad);
    let pixels = (0..sw * sh).map(|i| {
        let x = (i % sw) as f32 - pad as f32;
        let y = (i / sw) as f32 - pad as f32;
        if x < w as f32 * 0.25 {
            let gray = (20. + (x / scale).max(0.) * 1.2).clamp(20., 220.) as u8;
            if y < h as f32 * 0.25 {
                let v = if (x.max(0.) / (10. * scale)) as u32 % 2 == 0 { 12 } else { 231 };
                [v, v, v, 255] // coarse top-left test comb
            } else {
                [gray, gray, gray, 255]
            }
        } else if x < w as f32 * 0.46 {
            COLOR
        } else if x < w as f32 * 0.73 {
            let v = if (x / (6. * scale)) as u32 % 2 == 0 { 15 } else { 235 };
            [v, v, v, 255]
        } else {
            let gray = (230. + ((x - w as f32) / scale).min(0.) * 1.2).clamp(20., 230.) as u8;
            [gray, gray, gray, 255]
        }
    }).collect();
    Image { pixels, size: (sw, sh) }
}

fn render(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    shader: &glass_ps::GlassPs,
    input: &Image,
    panel: (u32, u32),
    margin: u32,
    pad: u32,
    scale: f32,
    look: &glass_ps::Look,
    ink: Option<&glass_ps::SurfaceInk>,
) -> Image {
    render_pass(device, context, shader, input, panel, margin, pad, scale, look, ink, None)
}

#[allow(clippy::too_many_arguments)]
fn render_pass(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    shader: &glass_ps::GlassPs,
    input: &Image,
    panel: (u32, u32),
    margin: u32,
    pad: u32,
    scale: f32,
    look: &glass_ps::Look,
    ink: Option<&glass_ps::SurfaceInk>,
    studio: Option<(&ID3D11PixelShader, [f32; 4])>,
) -> Image {
    let size = (panel.0 + 2 * margin, panel.1 + 2 * margin);
    let base = D3D11_TEXTURE2D_DESC {
        Width: size.0, Height: size.1, MipLevels: 1, ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        ..Default::default()
    };
    let source = texture(device, D3D11_TEXTURE2D_DESC {
        Width: input.size.0, Height: input.size.1, ..base
    }, Some(&input.pixels));
    let output = texture(device, D3D11_TEXTURE2D_DESC {
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as _, ..base
    }, None);
    let buffer = texture(device, D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _, ..base
    }, None);
    let mut target = None;
    unsafe { device.CreateRenderTargetView(&output, None, Some(&mut target)) }.unwrap();
    let target = target.unwrap();
    match studio {
        Some((pass, options)) => shader.draw_studio_fixture(&source, input.size, size, panel, margin,
            pad, CORNER_RADIUS, scale, look, &target, ink, pass, options).unwrap(),
        None => shader.draw_with_surface_ink(&source, None, input.size, size, panel, margin,
            pad, CORNER_RADIUS, scale, look, &target, ink).unwrap(),
    };
    shader.unbind();
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    let mut pixels = Vec::with_capacity((size.0 * size.1) as usize);
    unsafe {
        context.CopyResource(&buffer, &output);
        context.Map(&buffer, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
        for y in 0..size.1 {
            let row = mapped.pData.cast::<u8>().add((y * mapped.RowPitch) as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(row.cast::<Pixel>(), size.0 as usize));
        }
        context.Unmap(&buffer, 0);
    }
    Image { pixels, size }
}

fn composite(out: Pixel, backdrop: Pixel) -> image::Rgba<u8> {
    let blend = |c, b| c as u16 + ((255 - out[3] as u16) * b as u16 + 127) / 255;
    image::Rgba([
        blend(out[2], backdrop[2]).min(255) as u8,
        blend(out[1], backdrop[1]).min(255) as u8,
        blend(out[0], backdrop[0]).min(255) as u8,
        255,
    ])
}

fn warp() -> (ID3D11Device, ID3D11DeviceContext) {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None, D3D_DRIVER_TYPE_WARP, HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context),
        )
    }.unwrap();
    (device.unwrap(), context.unwrap())
}

#[test]
fn gpui_legacy_optical_launcher_compares_historical_and_tint_free_lenses() {
    let (device, context) = warp();
    let shader = glass_ps::GlassPs::new(&device, &context).unwrap();
    let lens = launcher_look(PanelBackground::Glass).unwrap();
    let export = std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &export { std::fs::create_dir_all(dir).unwrap(); }
    let mut metrics = String::from("Rows: unmodified synthetic backdrop | pre-#706 WebView | untinted optical control | live GPUI contrast.\nCaptured wallpapers, real desktop pixels, and user data: none. Tested with the actual production shader on WARP.\nHistorical center tint/ink are computed from the synthetic tile fixture; the native render has no frame-wide color wash.\n");
    for homogeneous in [0, 255] {
        let (_, light, ink) = webview_still(Image { pixels: vec![[homogeneous; 4]; 256], size: (16, 16) });
        assert_eq!(light, homogeneous == 255);
        assert_eq!(ink, 0);
    }

    for (dpi, height) in [(96, 64), (120, 64), (144, 64), (144, 418)] {
        let scale = dpi as f32 / 96.;
        let (w, h) = ((784. * scale) as u32, (height as f32 * scale) as u32);
        let panel = (w, h);
        let pad = (BLUR_PAD as f32 * scale).ceil() as u32;
        let input = synthetic(panel, pad, scale);
        let baseline_input = synthetic(panel, BLUR_PAD, scale);
        let mut luma_fixture = Vec::with_capacity(256);
        for y in 0..16 {
            for x in 0..16 {
                luma_fixture.push(input.at(pad + (2 * x + 1) * w / 32, pad + (2 * y + 1) * h / 32));
            }
        }
        let (tint, light, ink) = webview_still(Image { pixels: luma_fixture, size: (16, 16) });
        assert!((0.03..=0.12).contains(&tint[3]));
        // Historical window had space for a real contact shadow; portrait its
        // actual 44 physical px outer margin, fixed 58-px crop pad and lens.
        const LEGACY_MARGIN: u32 = super::super::SHADOW_MARGIN;
        let old = render(&device, &context, &shader, &baseline_input, panel, LEGACY_MARGIN, BLUR_PAD,
            scale, &glass_ps::Look::clear(tint), None);
        let modern = render(&device, &context, &shader, &input, panel, 0, pad, scale, &lens, None);
        let probe = shader.surface_ink(None).unwrap();
        let live = render(&device, &context, &shader, &input, panel, 0, pad, scale, &lens, Some(&probe));
        let flat = render(&device, &context, &shader, &input, panel, 0, pad, scale,
            &glass_ps::Look { depth: 0., ..lens }, None);
        let soft = render(&device, &context, &shader, &input, panel, 0, pad, scale,
            &glass_ps::Look { blur: 5.6, ..lens }, None);

        // Same silhouetted body, without the pre-#706 outside-shadow layer.
        assert_eq!(modern.at(0, 0)[3], 0);
        assert_eq!(modern.at(w - 1, 0)[3], 0);
        assert!(modern.at((16. * scale).ceil() as u32, 0)[3] >= 253);
        assert_eq!(modern.at(w / 2, h / 2)[3], 255);
        assert!(old.at(LEGACY_MARGIN + w / 2, LEGACY_MARGIN + h)[3] > 15);
        assert!((0..(16. * scale).ceil() as u32).any(|x| (1..254).contains(&modern.at(x, 1)[3])));
        let sample_x = w * 36 / 100;
        let center = modern.at(sample_x, h / 2);
        let historical = old.at(LEGACY_MARGIN + sample_x, LEGACY_MARGIN + h / 2);
        for k in 0..3 {
            let expected = ((1. - tint[3]) * center[k] as f32 + 255. * tint[2 - k] * tint[3]).round() as u8;
            assert!(expected.abs_diff(historical[k]) <= 2, "extra panel wash on channel {k}");
        }
        let band = (0.421 * height as f32).min(44.) * scale;
        let delta = |x| modern.at(x, h / 2)[0] as i16 - flat.at(x, h / 2)[0] as i16;
        let (left, right) = ((1..band as u32).map(delta).max().unwrap(),
            (1..band as u32).map(|x| delta(w - 1 - x)).min().unwrap());
        assert!(left > 4 && right < -4, "incorrect Snell bend polarity: {left}, {right}");
        let max_min = |im: &Image| {
            let bounds = (w * 52 / 100)..(w * 67 / 100);
            let (mut lo, mut hi) = (u8::MAX, 0_u8);
            for x in bounds {
                let v = im.at(x, h / 2)[0];
                lo = lo.min(v); hi = hi.max(v);
            }
            hi - lo
        };
        let (detail, frosted) = (max_min(&modern), max_min(&soft));
        assert!(detail > frosted.saturating_add(16), "2-DIP optics lost detail: {detail} vs {frosted}");
        let percent = dpi * 100 / 96;
        metrics.push_str(&format!(
            "{percent}% {height} DIP • historic wash {:.1}%, ink {ink}% on {} glass; bend left {left:+}/right {right:+}; center stripe range {detail} vs 5.6-DIP control {frosted}; center BGRA WebView {historical:?} → GPUI {center:?}.\n",
            tint[3] * 100., if light { "light" } else { "dark" },
        ));

        if let Some(dir) = &export {
            // Composite the three versions over the same synthetic patch.
            // Leave the historical outside contact shadow visible on its row.
            let m = LEGACY_MARGIN;
            let (ow, oh) = old.size;
            let picture = image::RgbaImage::from_fn(ow, 4 * oh, |x, row| {
                let y = row % oh;
                let back = input.at(x + pad - m, y + pad - m);
                match row / oh {
                    0 => composite([0; 4], back),
                    1 => composite(old.at(x, y), back),
                    2 if x >= m && x < m + w && y >= m && y < m + h =>
                        composite(modern.at(x - m, y - m), back),
                    3 if x >= m && x < m + w && y >= m && y < m + h =>
                        composite(live.at(x - m, y - m), back),
                    _ => composite([0; 4], back),
                }
            });
            picture.save(dir.join(format!("optics-ab-{percent}pct-{height}dip.png"))).unwrap();
        }
    }
    if let Some(dir) = export {
        std::fs::write(dir.join("measurements.txt"), metrics).unwrap();
    }
}

#[test]
fn gpui_optical_ink_keeps_a_bare_foreground_readable_when_the_scene_changes() {
    use crate::overlay::gpui_theme::Theme;
    use glass_ps::InkTone;
    let (device, context) = warp();
    let shader = glass_ps::GlassPs::new(&device, &context).unwrap();
    let lens = launcher_look(PanelBackground::Glass).unwrap();
    let panel = (980, 80); // compact Launcher at 125%
    let pad = 73;
    let size = (panel.0 + 2 * pad, panel.1 + 2 * pad);
    let scene = |low: u8, high: u8, block: u32| Image {
        size,
        pixels: (0..size.0 * size.1).map(|i| {
            let v = if (i % size.0) / block % 2 == 0 { low } else { high };
            [v, v, v, 255]
        }).collect(),
    };
    let draw = |source: &Image, opt: Option<&glass_ps::SurfaceInk>| {
        render(&device, &context, &shader, source, panel, 0, pad, 1.25, &lens, opt)
    };
    let linear = |v: f32| {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let read_body = |im: &Image, mode: InkTone| {
        let theme = Theme::for_mode(mode.mode()).optical_glass();
        let luma = |[r, g, b]: [f32; 3]| {
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let worst = [theme.text, theme.text_dim, theme.text_faint].into_iter().map(|fg| {
            let fg = luma([fg.r, fg.g, fg.b]);
            (12..panel.1 - 12).flat_map(|y| (12..panel.0 - 12).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let [b, g, r, a] = im.at(x, y);
                    assert_eq!(a, 255);
                    let bg = luma([r as f32 / 255., g as f32 / 255., b as f32 / 255.]);
                    (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
                }).fold(f32::INFINITY, f32::min)
        }).fold(f32::INFINITY, f32::min);
        assert!(worst >= 4.5, "{mode:?} foreground contrast dipped to {worst}");
        eprintln!("synthetic {mode:?} held-ink scene: worst label contrast {worst:.2}:1");
        let y = panel.1 / 2;
        let (mut lo, mut hi) = (u8::MAX, 0);
        for x in (panel.0 / 4)..(3 * panel.0 / 4) {
            let v = im.at(x, y)[0];
            lo = lo.min(v);
            hi = hi.max(v);
        }
        hi - lo
    };

    for (stable, opposite, expect) in [
        (scene(12, 12, 24), scene(147, 242, 24), InkTone::White),
        (scene(242, 242, 24), scene(5, 120, 24), InkTone::Black),
    ] {
        let ink = shader.surface_ink(None).unwrap();
        let opt = draw(&stable, Some(&ink));
        assert_eq!(ink.tone(), Some(expect));
        let raw = draw(&stable, None);
        assert_eq!(opt.at(panel.0 / 2, panel.1 / 2), raw.at(panel.0 / 2, panel.1 / 2));
        read_body(&opt, expect);

        // A moving opposite scene does not change the ink behind the UI's
        // back, or switch to Frost. The existing two-DIP optics still retain
        // real detail, while all the normal bare label tones remain readable.
        let moved = draw(&opposite, Some(&ink));
        assert_eq!(ink.tone(), Some(expect));
        assert!(read_body(&moved, expect) >= 10, "opposite scene lost texture");
        assert_eq!(moved.at(0, 0)[3], 0);
        let old_rim = draw(&opposite, None);
        assert_eq!(moved.at(panel.0 / 2, 0), old_rim.at(panel.0 / 2, 0));
    }
    for busy in [scene(8, 248, 13), scene(8, 248, size.0 / 2)] {
        let ink = shader.surface_ink(None).unwrap();
        let mixed = draw(&busy, Some(&ink));
        assert!(read_body(&mixed, ink.tone().unwrap()) > 20, "busy scene went flat");
    }
}

// Four phase samples isolate blur, not a shifted stripe's particular phase,
// scene grading, or the static directional light added after sampling.
fn phase_amplitude(values: [u8; 4]) -> f32 {
    let v = values.map(f32::from);
    ((v[0] - v[2]).hypot(v[1] - v[3])) * 0.5
}

fn wave(size: (u32, u32), period: f32, phase: usize) -> Image {
    Image {
        size,
        pixels: (0..size.0 * size.1).map(|i| {
            let turn = (i % size.0) as f32 / period + phase as f32 * 0.25;
            let v = (119. + 71. * (turn * std::f32::consts::TAU).sin()).round() as u8;
            [v, v, v, 255]
        }).collect(),
    }
}

// The left side away from its corners has a horizontal normal. Recover its
// first-order screen→source scale using the same Snell profile and the
// dx-fine pixel pair, to compare equivalent output frequencies rather than
// claiming a warped, naturally more crowded stripe is inherently "sharper".
fn left_edge_scale(x: u32, scale: f32, height_dip: u32, lens: glass_ps::Look) -> f32 {
    let band = (height_dip as f32 * lens.bezel).min(lens.max_bezel);
    let squircle = |t: f32| (t * (4. - t * (6. - t * (4. - t)))).max(0.).powf(0.25);
    let shift = |i: u32| {
        let t = (((i as f32 + 0.5) / scale) / band).clamp(0.001, 1.);
        let f = (squircle((t + 0.001).min(1.)) - squircle(t)) / 0.001;
        let a = (f * lens.depth).atan();
        band * lens.depth * (a - (a.sin() / 1.5).asin()).tan()
    };
    let pair = x & !1;
    (1. / lens.zoom + (shift(pair + 1) - shift(pair)) * scale).abs().clamp(0.72, 5.)
}

#[test]
fn gpui_optical_glass_balances_rim_and_center_softness_at_launcher_sizes() {
    let (device, context) = warp();
    let shader = glass_ps::GlassPs::new(&device, &context).unwrap();
    let modern = launcher_look(PanelBackground::Glass).unwrap();
    let original = glass_ps::Look { rim_frost: 0.12, balance_frost: false, ..modern };
    let mut records = String::from("WARP backdrop-only stripe modulation, 0–255. Lower means softer.\n");
    for dpi in [96, 120, 144] {
        for height in [64, 418] {
            let scale = dpi as f32 / 96.;
            let (w, h) = ((784. * scale) as u32, (height as f32 * scale) as u32);
            let pad = (BLUR_PAD as f32 * scale).ceil() as u32;
            let size = (w + 2 * pad, h + 2 * pad);
            let draw = |scene: &Image, lens: &glass_ps::Look| {
                render(&device, &context, &shader, scene, (w, h), 0, pad, scale, lens, None)
            };
            let xy_rim = (w / 2, (3. * scale) as u32);
            let xy_center = (w / 2, h / 2);
            let xy_side = ((8. * scale) as u32, h / 2);
            let signal = 10. * scale;
            let axis = left_edge_scale(xy_side.0, scale, height, modern);
            let mut old_rim = [0; 4];
            let mut old_center = [0; 4];
            let mut new_rim = [0; 4];
            let mut new_center = [0; 4];
            let mut new_normal = [0; 4];
            for phase in 0..4 {
                let tangent = wave(size, signal / modern.zoom, phase);
                let before = draw(&tangent, &original);
                let after = draw(&tangent, &modern);
                old_rim[phase] = before.at(xy_rim.0, xy_rim.1)[0];
                old_center[phase] = before.at(xy_center.0, xy_center.1)[0];
                new_rim[phase] = after.at(xy_rim.0, xy_rim.1)[0];
                new_center[phase] = after.at(xy_center.0, xy_center.1)[0];
                let normal = draw(&wave(size, signal * axis, phase), &modern);
                new_normal[phase] = normal.at(xy_side.0, xy_side.1)[0];
            }
            let (old_rim, old_center, rim, center, normal) = (
                phase_amplitude(old_rim), phase_amplitude(old_center),
                phase_amplitude(new_rim), phase_amplitude(new_center), phase_amplitude(new_normal)
            );
            let summary = format!(
                "{}% {height} DIP: historic edge/center {old_rim:.1}/{old_center:.1}, balanced tangential/center/normal {rim:.1}/{center:.1}/{normal:.1}; local source footprint {axis:.2}x\n",
                dpi * 100 / 96,
            );
            eprint!("{summary}");
            records.push_str(&summary);
            assert!(old_rim > old_center + 7., "historical sharp rim not reproduced");
            assert!((center - old_center).abs() <= 7., "center became a different material");
            assert!((rim - center).abs() <= 9., "edge remains perceptually sharper or blurrier");
            assert!((normal - center).abs() <= 16., "bent-side normal lost the intended softness");

            // Background filtering must not smear the separate rim light.
            let flat = Image { pixels: vec![[108, 108, 108, 255]; (size.0 * size.1) as usize], size };
            let old_light = draw(&flat, &original);
            let new_light = draw(&flat, &modern);
            for at in [(w / 2, 0), (0, h / 2), (w - 1, h / 2), (w / 2, h - 1), (0, 0)] {
                let before = old_light.at(at.0, at.1);
                let after = new_light.at(at.0, at.1);
                assert_eq!(before[3], after[3]);
                assert!(before.into_iter().zip(after).all(|(a, b)| a.abs_diff(b) <= 1));
            }
        }
    }
    if let Some(dir) = std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rim-softness.txt"), records).unwrap();
    }
}
