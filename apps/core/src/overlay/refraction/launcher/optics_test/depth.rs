//! Exact Launcher Depth pass on WARP with authored textures, not a window
//! capture test. All readbacks here are from known fixture textures only.
use super::*;
use crate::overlay::gpui_theme::Theme;
use glass_ps::InkTone;

struct Rig {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    shader: glass_ps::GlassPs,
    depth: glass_ps::LauncherDepthPass,
    map: glass_ps::LauncherDepthPass,
}
impl Rig {
    fn new() -> Self {
        let (dev, ctx) = warp();
        let shader = glass_ps::GlassPs::new(&dev, &ctx).unwrap();
        let depth = shader.launcher_depth().unwrap();
        let map = shader.launcher_depth_map().unwrap();
        Self { dev, ctx, shader, depth, map }
    }

    fn draw(&self, f: Frame, src: &Image, ink: &glass_ps::SurfaceInk, map: bool) -> Image {
        // Exercise a production-style crop, with magenta pixels outside the
        // crop that must not enter the rendered client.
        const LEFT: u32 = 11;
        const TOP: u32 = 9;
        let sw = src.size.0 + LEFT + 7;
        let sh = src.size.1 + TOP + 5;
        let a = Image {
            size: (sw, sh),
            pixels: (0..sw * sh).map(|i| {
                let (x, y) = (i % sw, i / sw);
                if (LEFT..LEFT + src.size.0).contains(&x) && (TOP..TOP + src.size.1).contains(&y) {
                    src.at(x - LEFT, y - TOP)
                } else {
                    [255, 0, 255, 255]
                }
            }).collect(),
        };
        let rect = D3D11_BOX {
            left: LEFT, top: TOP, right: LEFT + src.size.0, bottom: TOP + src.size.1,
            front: 0, back: 1,
        };
        let pass = if map { &self.map } else { &self.depth };
        render_from(&self.dev, &self.ctx, &self.shader, &a, f.panel, |src_tex, target| {
            self.shader.draw_launcher_depth(pass, src_tex, Some(&rect), src.size, f.panel,
                f.pad, CORNER_RADIUS, f.scale, target, ink).unwrap();
        })
    }
}

#[derive(Clone, Copy)]
struct Frame {
    panel: (u32, u32),
    pad: u32,
    scale: f32,
}
impl Frame {
    fn new(dpi: u32, height_dip: u32) -> Self {
        let scale = dpi as f32 / 96.;
        Self {
            panel: ((784. * scale) as u32, (height_dip as f32 * scale) as u32),
            pad: (BLUR_PAD as f32 * scale).ceil() as u32,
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
    fn label_bounds(self) -> (u32, u32, u32, u32) {
        let inset = (14. * self.scale).ceil() as u32;
        (inset, inset,
            self.panel.0 - inset, self.panel.1 - inset)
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
    let r = CORNER_RADIUS * f.scale;
    let hx = f.panel.0 as f32 * 0.5;
    let hy = f.panel.1 as f32 * 0.5;
    let shift = |x, y| {
        let [yh, xl, xh, yl] = mapped.at(x, y);
        let unpack = |hi, lo| (((hi as u16 * 256 + lo as u16) as f32 / 65535.) - 0.5) * 256.;
        (unpack(xh, xl), unpack(yh, yl))
    };
    let body = shift(f.panel.0 / 2, f.panel.1 / 2);
    assert!(body.0.abs() < 0.004 && body.1.abs() < 0.004, "center was magnified");
    let edge = shift(2, f.panel.1 / 2).0;
    let opposite = shift(f.panel.0 - 3, f.panel.1 / 2).0;
    let top = shift(f.panel.0 / 2, 2).1;
    let bottom = shift(f.panel.0 / 2, f.panel.1 - 3).1;
    assert!(edge > 2. && opposite < -2. && top > 2. && bottom < -2., "not a true inward bend");
    let mut min_det = f32::INFINITY;
    for y in (2..f.panel.1 - 2).step_by(2) {
        for x in (2..f.panel.0 - 2).step_by(2) {
            let a = ((x as f32 + 0.5 - hx).abs() - (hx - r)).max(0.);
            let b = ((y as f32 + 0.5 - hy).abs() - (hy - r)).max(0.);
            if a.hypot(b) + 2.2 >= r { continue; }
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


fn center(f: Frame) -> (u32, u32) { (f.panel.0 / 2, f.panel.1 / 2) }

#[test]
fn gpui_launcher_depth_has_a_continuous_map_through_resize_and_dpi() {
    let rig = Rig::new();
    // Already safe under white ink; a flat swatch above the accessibility
    // compression knee would be an invalid test of material color identity.
    const BASE: Pixel = [36, 58, 88, 255];
    let ink = rig.shader.surface_ink(Some(InkTone::White)).unwrap();
    for dpi in [96, 120, 144] {
        let mut bends = vec![];
        let mut first = None;
        // Revisit compact after intermediate/expanded GPU textures replaced it.
        for height in [64, 77, 79, 142, 209, 211, 418, 64] {
            let f = Frame::new(dpi, height);
            let flat = f.pixels(|_, _| BASE);
            let mapped = rig.draw(f, &flat, &ink, true);
            let (bend, det) = geometry(f, &mapped);
            eprintln!("Depth {}% {height} DIP: signed shift {bend:.2} DIP / J={det:.3}", dpi * 100 / 96);
            bends.push(bend);
            if [64, 142, 418].contains(&height) {
                let pane = rig.draw(f, &flat, &ink, false);
                let (x, y) = center(f);
                assert_eq!(pane.at(x, y), BASE, "center gained a tint or wrong-size source");
                assert_eq!(pane.at(0, 0), [0; 4], "corner gained a second layer");
                assert_eq!(pane.at(f.panel.0 - 1, f.panel.1 - 1), [0; 4]);
                assert!((0..(CORNER_RADIUS * f.scale).ceil() as u32)
                    .any(|i| (1..254).contains(&pane.at(i, 1)[3])), "silhouette lacks device-pixel AA");
                if height == 64 {
                    if let Some(saved) = &first {
                        assert_eq!(&pane.pixels, saved, "A -> B -> A reused a stale render");
                    } else {
                        first = Some(pane.pixels);
                    }
                }
            }
        }
        assert!((bends[2] - bends[1]).abs() < 0.6, "jump entering adaptive range");
        assert!((bends[5] - bends[4]).abs() < 0.6, "jump leaving adaptive range");
        assert!(bends[6] > bends[0] * 2., "the long pane uses the compact bend");
        assert_eq!(bends[0], bends[7]);
    }
}

fn light_center(f: Frame, blank: &Image, lit: &Image) -> (f32, f32) {
    let edge_y = (6. * f.scale).ceil() as u32;
    let mut energy = 0.;
    let mut moment = 0.;
    let mut peak = 0_f32;
    for x in 0..f.panel.0 {
        for y in 1..edge_y {
            let s = (luma(lit.at(x, y)) - luma(blank.at(x, y))).max(0.);
            energy += s;
            moment += s * x as f32 / f.panel.0 as f32;
            peak = peak.max(s);
        }
    }
    (moment / energy.max(0.000001), peak)
}

#[test]
fn gpui_launcher_depth_tracks_local_rim_light_without_tint_or_ink_flicker() {
    let rig = Rig::new();
    let mut log = String::from("Exact Launcher Depth pass, D3D11 WARP, synthetic backdrop only.\n");
    let out = std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &out { std::fs::create_dir_all(dir).unwrap(); }
    for dpi in [96, 120, 144] {
        for height in [64, 142, 418] {
            let f = Frame::new(dpi, height);
            let ink = rig.shader.surface_ink(None).unwrap();
            let blank = rig.draw(f, &f.pixels(|_, _| [31, 31, 31, 255]), &ink, false);
            assert_eq!(ink.tone(), Some(InkTone::White));
            let (x, y) = center(f);
            let mut centroids = vec![];
            for position in [0.25, 0.5, 0.75] {
                let lit = rig.draw(f, &lamp(f, position), &ink, false);
                assert_eq!(blank.at(x, y), lit.at(x, y), "the center changed as the rim lit");
                let (cx, peak) = light_center(f, &blank, &lit);
                assert!(peak > 0.018, "dynamic light is invisible");
                assert!((cx - position).abs() <= 0.09, "light stayed painted in one place: {cx:.2}");
                centroids.push(cx);
            }
            let inverse = f.pixels(|x, _| {
                let v = if (x * 21.).floor() as i32 % 2 == 0 { 126 } else { 246 };
                [v, v, v, 255]
            });
            let busy = rig.draw(f, &inverse, &ink, false);
            assert_eq!(ink.tone(), Some(InkTone::White), "ink flipped behind the UI");
            let white = contrast(f, &busy, InkTone::White);
            let dark_ink = rig.shader.surface_ink(None).unwrap();
            let light = f.pixels(|_, _| [242, 242, 242, 255]);
            let bright = rig.draw(f, &light, &dark_ink, false);
            assert_eq!(dark_ink.tone(), Some(InkTone::Black));
            assert_eq!(bright.at(x, y), [242, 242, 242, 255]);
            let inverse = f.pixels(|x, _| {
                let v = if (x * 21.).floor() as i32 % 2 == 0 { 6 } else { 122 };
                [v, v, v, 255]
            });
            let busy = rig.draw(f, &inverse, &dark_ink, false);
            assert_eq!(dark_ink.tone(), Some(InkTone::Black));
            let black = contrast(f, &busy, InkTone::Black);
            let row = format!("{}% {height} DIP: glint {centroids:.2?}, bare-label contrast {white:.2}/{black:.2}:1\n",
                dpi * 100 / 96);
            eprint!("{row}");
            log.push_str(&row);
            if let Some(dir) = &out
                && dpi == 144 && [64, 418].contains(&height) {
                for light in [0., 1.] {
                    let backdrop = wallpaper(f, light, 0.72);
                    let k = rig.shader.surface_ink(None).unwrap();
                    let depth = rig.draw(f, &backdrop, &k, false);
                    let control = render(&rig.dev, &rig.ctx, &rig.shader, &backdrop, f.panel, 0, f.pad,
                        f.scale, &launcher_look(PanelBackground::Glass).unwrap(), Some(&k));
                    let (w, h) = f.panel;
                    let sheet = image::RgbaImage::from_fn(w, h * 3, |x, i| {
                        let y = i % h;
                        let material = match i / h { 0 => [0; 4], 1 => control.at(x, y), _ => depth.at(x, y) };
                        composite(material, backdrop.at(x + f.pad, y + f.pad))
                    });
                    sheet.save(dir.join(format!("launcher-depth-{}-{height}dip.png",
                        if light == 0. { "cool" } else { "bright" }))).unwrap();
                }
            }
        }
    }
    if let Some(dir) = out {
        std::fs::write(dir.join("launcher-depth.txt"), log).unwrap();
    }
}
