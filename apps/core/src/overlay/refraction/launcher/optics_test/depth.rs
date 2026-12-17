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


// Measure only inside the fully covered surface, not the actual 1 px alpha
// silhouette. A profile reads inward through straight sides or the 16 DIP
// round corner. Rates are encoded luminance levels per DIP, not device px.
fn relief_profile(f: Frame, im: &Image, corner: bool, opposite: bool) -> Vec<(f32, f32)> {
    let mut samples = Vec::new();
    for i in 0..(25. * f.scale).ceil() as u32 {
        let p = (i as f32 + 0.5) / f.scale;
        let (x, y, d) = if corner {
            let radius = CORNER_RADIUS;
            let d = if p < radius { radius - std::f32::consts::SQRT_2 * (radius - p) } else { p };
            (i, i, d)
        } else {
            (f.panel.0 / 2, i, p)
        };
        let pixel = if opposite { im.at(f.panel.0 - 1 - x, f.panel.1 - 1 - y) } else { im.at(x, y) };
        if pixel[3] == 255 && d >= 0.75 {
            samples.push((d, luma(pixel) * 255.));
        }
    }
    assert!(samples.len() > 12);
    samples
}

fn relief_slope(v: &[(f32, f32)]) -> (f32, f32) {
    let delta: Vec<f32> = v.windows(2)
        .map(|s| (s[1].1 - s[0].1) / (s[1].0 - s[0].0)).collect();
    let max = delta.iter().map(|x| x.abs()).fold(0., f32::max);
    let step = delta.windows(2).map(|s| (s[1] - s[0]).abs()).fold(0., f32::max);
    (max, step)
}

fn dark_ramp(f: Frame, lamp_x: Option<f32>) -> Image {
    f.pixels(|x, y| {
        let flat_gradient = 12. + 12. * x.clamp(0., 1.) + 7. * y.clamp(0., 1.);
        let lobe = lamp_x.map_or(0., |position| {
            let py = y * f.panel.1 as f32 / f.scale;
            let soft = (-((x - position).powi(2) / 0.012 + (py + 14.).powi(2) / 78.)).exp();
            85. * soft * (-py / 3.).clamp(0., 1.)
        });
        let encoded = (flat_gradient + lobe).round() as u8;
        [encoded, encoded, encoded, 255]
    })
}

fn dark_grid(f: Frame) -> Image {
    f.pixels(|x, y| {
        let axis = |p: f32, count: f32| {
            let cell = p.rem_euclid(1. / count) * count;
            (1. - (cell - 0.5).abs() / 0.16).clamp(0., 1.)
        };
        let line = axis(x, 56.).max(axis(y, f.panel.1 as f32 / (f.scale * 14.)));
        let base = 24. + 15. * x.clamp(0., 1.);
        let v = (base + 31. * line) as u8;
        [v, v, v, 255]
    })
}

fn diagonal_ray_is_continuous(f: Frame, map: &Image) {
    let mut last = None::<f32>;
    for i in ((7.0 * f.scale).ceil() as u32)..(25.0 * f.scale).ceil() as u32 {
        // This path crosses the corner's optical turn, not the straight edge
        // in the map check above. Verify one direction on opposite corners.
        let unpack = |[yh, xl, xh, yl]: Pixel| {
            let word = |hi, lo| ((hi as u16 * 256 + lo as u16) as f32 / 65535. - 0.5) * 256.;
            (word(xh, xl), word(yh, yl))
        };
        let (x, y) = unpack(map.at(i, i));
        let (a, b) = unpack(map.at(f.panel.0 - 1 - i, f.panel.1 - 1 - i));
        assert!(x >= -0.006 && y >= -0.006 && a <= 0.006 && b <= 0.006, "bend reversed around a corner");
        assert!((x - y).abs() < 0.7 && (a - b).abs() < 0.7, "rounded turn stopped following its diagonal");
        let projected = (x + y) * std::f32::consts::FRAC_1_SQRT_2;
        if let Some(prev) = last {
            assert!(projected <= prev + 0.12 && prev - projected <= 1.7 / f.scale,
                "corner shoulder stripes/jumps: {prev:.2} → {projected:.2}");
        }
        last = Some(projected);
    }
}

#[test]
fn gpui_launcher_depth_has_smooth_dark_relief_no_second_rim_and_local_light() {
    let rig = Rig::new();
    let out = std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &out { std::fs::create_dir_all(dir).unwrap(); }
    let mut report = String::from(
        "Dark relief: exact WARP production shader on generated black/constant-gradient/grid textures.\n\
         Radial values exclude the real AA silhouette. No user desktop pixels or capture.\n");
    for dpi in [96, 120, 144] {
        for height in [64, 418] {
            let f = Frame::new(dpi, height);
            let black = f.pixels(|_, _| [0, 0, 0, 255]);
            let near = dark_ramp(f, None);
            let ink = rig.shader.surface_ink(None).unwrap();
            let b = rig.draw(f, &black, &ink, false);
            assert_eq!(ink.tone(), Some(InkTone::White), "a new purely black scene must not choose black ink");
            assert_eq!(b.at(f.panel.0 / 2, f.panel.1 / 2), [0, 0, 0, 255], "black body gained tint");

            let left = relief_profile(f, &b, true, false);
            let opposite = relief_profile(f, &b, true, true);
            let peak = |r: &[(f32, f32)]| r.iter().map(|v| v.1).fold(0., f32::max);
            let light_peak = peak(&left);
            assert!((10.0..=23.0).contains(&light_peak), "black relief either invisible or too strong: {light_peak}");
            assert!(peak(&opposite) <= 2., "the dark-side rim acquired an artificial line");
            // Only one band above a small display-scale relief threshold.
            let rises = left.windows(2).filter(|v| v[0].1 <= 4. && v[1].1 > 4.).count();
            assert!(rises <= 1, "double lobe on black rim");

            let text_black = rig.shader.surface_ink(Some(InkTone::Black)).unwrap();
            let held = rig.draw(f, &black, &text_black, false);
            let shaded = rig.draw(f, &near, &ink, false);
            let shaded_black = rig.draw(f, &near, &text_black, false);
            contrast(f, &held, InkTone::Black);
            contrast(f, &shaded, InkTone::White);
            contrast(f, &shaded_black, InkTone::Black);
            let mut maxima = (0_f32, 0_f32);
            for pane in [&b, &held, &shaded, &shaded_black] {
                for corner in [false, true] {
                    let (slope, step) = relief_slope(&relief_profile(f, pane, corner, false));
                    maxima.0 = maxima.0.max(slope);
                    maxima.1 = maxima.1.max(step);
                    assert!(slope <= 6.6 && step <= 5.0, "hard inner seam at {dpi} DPI/{height} DIP corner={corner}: slope {slope:.2}, derivative jump {step:.2}");
                }
            }

            let mut frames = vec![];
            let mut centroids = vec![];
            let mut min_peak = f32::INFINITY;
            for lamp in [0.26, 0.50, 0.74] {
                let lit = rig.draw(f, &dark_ramp(f, Some(lamp)), &ink, false);
                let (cx, strength) = light_center(f, &shaded, &lit);
                assert!((cx - lamp).abs() <= 0.095 && strength >= 5.0 / 255., "dark glint too faint or stuck at {dpi} DPI/{height} DIP from lamp {lamp:.2}: {cx:.2}/{strength:.4}");
                assert_eq!(lit.at(f.panel.0 / 2, f.panel.1 / 2), shaded.at(f.panel.0 / 2, f.panel.1 / 2));
                frames.push(lit);
                centroids.push(cx);
                min_peak = min_peak.min(strength);
            }
            let map = rig.draw(f, &black, &ink, true);
            diagonal_ray_is_continuous(f, &map);
            let line = format!(
                "{}% {height} DIP: black corner relief {light_peak:.1}/255, max slope {:.2}/DIP, max derivative change {:.2}/DIP, dark light centers {centroids:.2?}, weakest glint {:.1}/255.\n",
                dpi * 100 / 96, maxima.0, maxima.1, 255. * min_peak,
            );
            eprint!("{line}");
            report.push_str(&line);
            if let Some(dir) = &out
                && dpi == 144 {
                let grid = dark_grid(f);
                let bent = rig.draw(f, &grid, &ink, false);
                let (w, h) = f.panel;
                // Black; dark gradient with low light moving left/middle/right;
                // then grid source and grid through the rounded optics.
                let sheet = image::RgbaImage::from_fn(w, h * 6, |x, y| {
                    let iy = y % h;
                    let (pixel, backdrop) = match y / h {
                        0 => (b.at(x, iy), black.at(x + f.pad, iy + f.pad)),
                        1..=3 => (frames[(y / h - 1) as usize].at(x, iy), near.at(x + f.pad, iy + f.pad)),
                        4 => ([0; 4], grid.at(x + f.pad, iy + f.pad)),
                        _ => (bent.at(x, iy), grid.at(x + f.pad, iy + f.pad)),
                    };
                    composite(pixel, backdrop)
                });
                sheet.save(dir.join(format!("launcher-depth-dark-relief-{height}dip.png"))).unwrap();
            }
        }
    }
    if let Some(dir) = out { std::fs::write(dir.join("launcher-depth-dark-relief.txt"), report).unwrap(); }
}


#[test]
fn gpui_launcher_depth_contrast_knees_do_not_show_on_a_constant_gradient() {
    let rig = Rig::new();
    let mut report = String::from("Exact WARP tone-knee tests, constant encoded-gray ramp, synthetic only.\n");
    for dpi in [96, 120, 144] {
        let f = Frame::new(dpi, 142);
        let (x, y) = center(f);
        let before = (4. * f.scale).round() as u32;
        let after = (9. * f.scale).round() as u32;
        for (tone, threshold) in [(InkTone::White, 75.0), (InkTone::Black, 173.0)] {
            let ink = rig.shader.surface_ink(Some(tone)).unwrap();
            let ramp = f.pixels(|x, _| {
                let v = (threshold + (x - 0.5) * 784. * 1.7).round().clamp(0., 255.) as u8;
                [v, v, v, 255]
            });
            let pane = rig.draw(f, &ramp, &ink, false);
            let sample = |sx| pane.at(sx, y)[0] as f32;
            let px = (after - before) as f32 / f.scale;
            let a = (sample(x - before) - sample(x - after)) / px;
            let b = (sample(x + after) - sample(x + before)) / px;
            let delta = (a - b).abs();
            assert!((x - after..x + after).all(|i| sample(i) <= sample(i + 1)), "a tone knee reversed a continuous gradient");
            assert!(delta <= 1.25 && a >= 0.65 && b >= 0.65, "visible knee {tone:?} @ {dpi} DPI: {a:.2}/{b:.2}");
            let line = format!("{}% {tone:?}: local slope {a:.2} → {b:.2} encoded luma levels per DIP.\n", dpi * 100 / 96);
            eprint!("{line}");
            report.push_str(&line);
        }
    }
    if let Some(dir) = std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("launcher-depth-tone-knees.txt"), report).unwrap();
    }
}
