//! Offscreen art direction, not a fourth production material. Every frame
//! comes from an authored mathematical scene, with no HWND or capture input.
use super::*;
use crate::overlay::gpui_theme::Theme;

#[derive(Clone, Copy)]
enum Profile { Rolled, Lightfield, Depth }
impl Profile {
    const ALL: [Self; 3] = [Self::Rolled, Self::Lightfield, Self::Depth];
    fn name(self) -> &'static str {
        match self { Self::Rolled => "Rolled", Self::Lightfield => "Lightfield", Self::Depth => "Depth" }
    }
    fn options(self, light: bool, shadow: bool, map: bool) -> [f32; 4] {
        [self as u8 as f32 + 1., u8::from(shadow) as f32,
            u8::from(light) as f32, u8::from(map) as f32]
    }
}

struct Studio {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    shader: glass_ps::GlassPs,
    pass: ID3D11PixelShader,
    look: glass_ps::Look,
}
impl Studio {
    fn new() -> Self {
        let (device, ctx) = warp();
        let shader = glass_ps::GlassPs::new(&device, &ctx).unwrap();
        let pass = shader.studio_shader().unwrap();
        let look = launcher_look(PanelBackground::Glass).unwrap();
        Self { device, ctx, shader, pass, look }
    }

    fn frame(&self, scene: &Image, frame: Frame, profile: Option<[f32; 4]>, ink: Option<&glass_ps::SurfaceInk>) -> Image {
        render_pass(&self.device, &self.ctx, &self.shader, scene, frame.panel, frame.margin,
            frame.pad, frame.scale, &self.look, ink, profile.map(|p| (&self.pass, p)))
    }
}

#[derive(Clone, Copy)]
struct Frame {
    panel: (u32, u32),
    margin: u32,
    pad: u32,
    scale: f32,
}
impl Frame {
    fn new(dpi: u32, height_dip: u32) -> Self {
        let scale = dpi as f32 / 96.;
        Self {
            panel: ((784. * scale) as u32, (height_dip as f32 * scale) as u32),
            margin: (52. * scale).ceil() as u32,
            pad: (82. * scale).ceil() as u32,
            scale,
        }
    }
    fn pixels(self, mut paint: impl FnMut(f32, f32) -> Pixel) -> Image {
        let w = self.panel.0 + 2 * self.pad;
        let h = self.panel.1 + 2 * self.pad;
        Image { size: (w, h), pixels: (0..w * h).map(|i| {
            paint((i % w) as f32 / self.panel.0 as f32 - self.pad as f32 / self.panel.0 as f32,
                (i / w) as f32 / self.panel.1 as f32 - self.pad as f32 / self.panel.1 as f32)
        }).collect() }
    }
    fn height(self) -> u32 { self.panel.1 + 2 * self.margin }
    fn label_bounds(self) -> (u32, u32, u32, u32) {
        let inset = (14. * self.scale).ceil() as u32;
        (self.margin + inset, self.margin + inset,
            self.margin + self.panel.0 - inset, self.margin + self.panel.1 - inset)
    }
}

fn wallpaper(f: Frame, light: f32, lamp: f32) -> Image {
    f.pixels(|x, y| {
        let y = (y - 0.5) * (f.panel.1 as f32 / f.panel.0 as f32) + 0.50;
        let sweep = (x * 1.24 + 0.36 * (x * 3.48 - y * 9.5).sin()
            + 0.6 * (y - 0.50)).clamp(0., 1.);
        let dune = (-(y - 0.50 - 0.11 * (x * 4.5).sin()).abs() / 0.094).exp();
        let fine = 0.027 * (x * 189.0 + y * 126.0).sin()
            + 0.020 * (x * 84.0 - y * 151.0).cos();
        let dx = x - lamp;
        let dy = y - (0.4 + 0.016 * (x * 10.).sin());
        let flare = (-(dx * dx / 0.032 + dy * dy / 0.009)).exp();
        let far = (-((x - 0.82).powi(2) + 3. * (y - 0.65).powi(2)) / 0.095).exp();
        let tone = |night: f32, day: f32, flare_gain: f32, wave_gain: f32| {
            ((night * (1. - light) + day * light + flare_gain * flare + wave_gain * dune + fine)
                .clamp(0., 1.) * 255.).round() as u8
        };
        [tone(0.31 + 0.10 * far, 0.72 + 0.07 * sweep, 0.13, 0.137),
            tone(0.12 + 0.19 * sweep, 0.64 + 0.17 * sweep, 0.48, 0.13),
            tone(0.06 + 0.07 * sweep, 0.75 + 0.14 * sweep, 0.74, 0.08), 255]
    })
}

fn lamp(f: Frame, x0: f32) -> Image {
    f.pixels(|x, y| {
        let above = y * f.panel.1 as f32 / f.scale;
        // The lamp sits wholly above the glass, so the reflected motion
        // cannot be mistaken for the material's transmitted image.
        let lobe = (-((x - x0).powi(2) / 0.012 + (above + 14.).powi(2) / 64.)).exp();
        let gate = (-above / 3.).clamp(0., 1.);
        let c = (31. + 216. * lobe * gate).round() as u8;
        [c, c, c, 255]
    })
}

fn geometry(f: Frame, mapped: &Image) -> (f32, f32) {
    let r = 16. * f.scale;
    let hx = f.panel.0 as f32 * 0.5;
    let hy = f.panel.1 as f32 * 0.5;
    let shift = |x, y| {
        let [yh, xl, xh, yl] = mapped.at(x, y);
        let unpack = |hi, lo| (((hi as u16 * 256 + lo as u16) as f32 / 65535.) - 0.5) * 256.;
        (unpack(xh, xl), unpack(yh, yl))
    };
    let body = shift(f.margin + f.panel.0 / 2, f.margin + f.panel.1 / 2);
    assert!(body.0.abs() < 0.004 && body.1.abs() < 0.004, "center was magnified");
    let edge = shift(f.margin + 2, f.margin + f.panel.1 / 2).0;
    let opposite = shift(f.margin + f.panel.0 - 3, f.margin + f.panel.1 / 2).0;
    assert!(edge > 1. && opposite < -1., "not a true inward bend");
    let mut min_det = f32::INFINITY;
    for y in (2..f.panel.1 - 2).step_by(2) {
        for x in (2..f.panel.0 - 2).step_by(2) {
            let a = ((x as f32 + 0.5 - hx).abs() - (hx - r)).max(0.);
            let b = ((y as f32 + 0.5 - hy).abs() - (hy - r)).max(0.);
            if a.hypot(b) + 2.2 >= r { continue; }
            let (x, y) = (x + f.margin, y + f.margin);
            let (xp, yp) = shift(x + 1, y);
            let (xm, ym) = shift(x - 1, y);
            let (xq, yq) = shift(x, y + 1);
            let (xr, yr) = shift(x, y - 1);
            let k = f.scale * 0.5;
            let determinant = (1. + k * (xp - xm)) * (1. + k * (yq - yr))
                - k * (xq - xr) * k * (yp - ym);
            min_det = min_det.min(determinant);
        }
    }
    assert!(min_det > 0.04, "map folds in the tested interior: {min_det:.3}");
    (edge, min_det)
}

fn contrast(f: Frame, image: &Image, ink: glass_ps::InkTone) -> f32 {
    let theme = Theme::for_mode(ink.mode()).optical_glass();
    let linear = |v: f32| if v < 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let pixel = |r, g, b| 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    let (x0, y0, x1, y1) = f.label_bounds();
    let mut worst = f32::INFINITY;
    for fg in [theme.text, theme.text_dim, theme.text_faint] {
        let light = pixel(fg.r, fg.g, fg.b);
        for y in (y0..y1).step_by(3) {
            for x in (x0..x1).step_by(3) {
                let [b, g, r, _] = image.at(x, y);
                let bg = pixel(r as f32 / 255., g as f32 / 255., b as f32 / 255.);
                worst = worst.min((bg.max(light) + 0.05) / (bg.min(light) + 0.05));
            }
        }
    }
    assert!(worst >= 4.5, "bare label contrast {worst:.2}");
    worst
}

fn top_trace(f: Frame, on: &Image, off: &Image) -> Vec<f32> {
    (0..f.panel.0).map(|x| {
        // Diff against the same refracting pane with illumination disabled,
        // which isolates the animated rim instead of counting the lamp.
        let mut sum = 0.;
        for dy in 1..(6. * f.scale).ceil() as u32 {
            let a = luma(on.at(f.margin + x, f.margin + dy));
            let b = luma(off.at(f.margin + x, f.margin + dy));
            sum += (a - b).max(0.);
        }
        sum
    }).collect()
}
fn centroid(trace: &[f32]) -> f32 {
    let total: f32 = trace.iter().sum();
    trace.iter().enumerate().map(|(i, v)| *v * i as f32).sum::<f32>()
        / (total * trace.len() as f32).max(0.00001)
}

fn collate(f: Frame, scene: &Image, examples: &[Image]) -> image::RgbaImage {
    let (w, h) = examples[0].size;
    image::RgbaImage::from_fn(w, h * (examples.len() as u32 + 1), |x, iy| {
        let row = iy / h;
        let y = iy % h;
        let stage = if row == 0 { [0; 4] } else { examples[row as usize - 1].at(x, y) };
        composite(stage, scene.at(x + f.pad - f.margin, y + f.pad - f.margin))
    })
}

#[test]
fn glass_studio_warp_maps_light_shadows_and_publishes_comparison() {
    let rig = Studio::new();
    let mut log = String::from(
        "Glass Studio — authored scenes and actual D3D11 WARP; no desktop or capture.\n\
         Ordering per sheet, top to bottom: source, #738 reference, Rolled, Lightfield, Depth.\n\
         No captions are rendered: these proofs isolate the optical layer.\n\
         Shadow is offscreen only. Displacement units are real DIPs; determinant >0 means no fold in the tested grid.\n",
    );
    let out = std::env::var_os("NEX_TEST_GLASS_STUDIO_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &out { std::fs::create_dir_all(dir).unwrap(); }

    for dpi in [96, 120, 144] {
        for h in [64, 418] {
            let f = Frame::new(dpi, h);
            let flat = f.pixels(|_, _| [110, 110, 110, 255]);
            for profile in Profile::ALL {
                let map = rig.frame(&flat, f, Some(profile.options(false, false, true)), None);
                let (edge, det) = geometry(f, &map);
                log.push_str(&format!("{}% {h} DIP {}: signed bend {edge:+.2} DIP, min Jacobian {det:.3}.\n",
                    dpi * 100 / 96, profile.name()));
            }
        }
    }

    for h in [64, 418] {
        let f = Frame::new(120, h);
        let dark_ink = rig.shader.surface_ink(Some(glass_ps::InkTone::Black)).unwrap();
        let light_ink = rig.shader.surface_ink(Some(glass_ps::InkTone::White)).unwrap();
        let split = f.pixels(|x, _| {
            let v = if x < 0.46 { 28 } else { 237 };
            [v, v, v, 255]
        });
        let light = f.pixels(|_, _| [234, 234, 234, 255]);
        let dark = f.pixels(|_, _| [19, 19, 19, 255]);
        let navy = f.pixels(|_, _| [114, 46, 22, 255]);
        for profile in Profile::ALL {
            let fx = Some(profile.options(true, true, false));
            let mut worst = f32::INFINITY;
            for (source, probe, tone) in [
                (&split, &dark_ink, glass_ps::InkTone::Black),
                (&split, &light_ink, glass_ps::InkTone::White),
                (&light, &dark_ink, glass_ps::InkTone::Black),
                (&dark, &light_ink, glass_ps::InkTone::White),
            ] {
                let image = rig.frame(source, f, fx, Some(probe));
                worst = worst.min(contrast(f, &image, tone));
                assert!(image.pixels.iter().all(|[b, g, r, _]| b.abs_diff(*g) <= 1 && g.abs_diff(*r) <= 1),
                    "a neutral scene gained a color fringe");
            }
            let neutral = rig.frame(&navy, f, fx, None);
            let (cx, cy) = (f.margin + f.panel.0 / 2, f.margin + f.panel.1 / 2);
            assert!(neutral.at(cx, cy).into_iter().zip([114, 46, 22, 255])
                .all(|(a, b)| a.abs_diff(b) <= 1), "extra grade changed the quiet center");
            let shadow = neutral.at(cx, f.margin + f.panel.1 + 4)[3];
            assert_eq!(neutral.at(cx, f.height() - 1)[3], 0);
            let light_only = rig.frame(&navy, f, Some(profile.options(true, false, false)), None);
            assert_eq!(light_only.at(cx, cy), neutral.at(cx, cy));
            if matches!(profile, Profile::Depth) {
                assert!(shadow > 10 && shadow < 60, "contact shadow lost or too heavy");
                assert_eq!(light_only.at(cx, f.margin + f.panel.1 + 4)[3], 0);
                let start = f.margin + f.panel.1 + (8. * f.scale) as u32;
                for y in start..f.height() - 1 {
                    assert!(neutral.at(cx, y)[3] >= neutral.at(cx, y + 1)[3]);
                }
            } else {
                assert_eq!(shadow, 0, "unrequested exterior shadow");
            }
            log.push_str(&format!("{h} DIP {}: contrast ≥{worst:.2}:1, no achromatic fringe, quiet center; exterior sample alpha {shadow}/255.\n", profile.name()));
        }
        if let Some(dir) = &out {
            for (name, scene, tone) in [
                ("cool-wallpaper", wallpaper(f, 0.00, 0.23), &light_ink),
                ("bright-wallpaper", wallpaper(f, 1.00, 0.68), &dark_ink),
            ] {
                let mut images = vec![rig.frame(&scene, f, None, Some(tone))];
                for profile in Profile::ALL {
                    images.push(rig.frame(&scene, f, Some(profile.options(true, true, false)), Some(tone)));
                }
                collate(f, &scene, &images).save(dir.join(format!("{name}-{h}dip.png"))).unwrap();
            }
        }
    }

    let f = Frame::new(120, 64);
    let mut image_stacks = Vec::new();
    for profile in Profile::ALL {
        let mut traces: Vec<Vec<f32>> = Vec::new();
        let mut max_change = 0_f32;
        for i in 0..9 {
            let scene = lamp(f, 0.22 + 0.56 * i as f32 / 8.);
            let on = rig.frame(&scene, f, Some(profile.options(true, true, false)), None);
            let off = rig.frame(&scene, f, Some(profile.options(false, true, false)), None);
            let trace = top_trace(f, &on, &off);
            if let Some(prev) = traces.last() {
                let change = trace.iter().zip(prev).map(|(a, b)| (a - b).abs())
                    .fold(0., f32::max) / (6. * f.scale).ceil() * 255.;
                max_change = max_change.max(change);
            }
            traces.push(trace);
        }
        let left = centroid(&traces[0]); let right = centroid(&traces[8]);
        let movement = right - left;
        assert!(movement > 0.16, "glint didn't follow the outside light: {movement:.3}");
        assert!(max_change < 30., "glint jumped too abruptly: {max_change:.2}/255");
        log.push_str(&format!("{}: moving-lamp glint centroid {left:.2} → {right:.2}; max local per-step change {max_change:.2}/255.\n", profile.name()));
    }
    if let Some(dir) = &out {
        for (name, x) in [("left", 0.22), ("center", 0.50), ("right", 0.78)] {
            let scene = lamp(f, x);
            let mut frames = vec![rig.frame(&scene, f, None, None)];
            for profile in Profile::ALL {
                frames.push(rig.frame(&scene, f, Some(profile.options(true, true, false)), None));
            }
            image_stacks.push((name, collate(f, &scene, &frames)));
        }
        // Three columns show a single synthetic lamp moving over time.
        let (w, h) = image_stacks[0].1.dimensions();
        let motion = image::RgbaImage::from_fn(3 * w, h, |x, y|
            *image_stacks[(x / w) as usize].1.get_pixel(x % w, y));
        motion.save(dir.join("moving-light-three-frames.png")).unwrap();
        std::fs::write(dir.join("read-measurements.txt"), &log).unwrap();
    }
    eprintln!("{log}");
}
