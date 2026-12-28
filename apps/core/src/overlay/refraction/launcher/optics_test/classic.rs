//! Archived production WebView glass vs the unmodified #738 look vs a
//! localized candidate. We never initialize a window or WGC here.
use super::*;
use crate::overlay::gpui_theme::Theme;
use super::super::{LauncherOptics, profile_look};

#[derive(Clone, Copy)]
struct Frame {
    dpi: u32,
    scale: f32,
    panel: (u32, u32),
    pad: u32,
}

impl Frame {
    fn new(dpi: u32, height: u32) -> Self {
        let scale = dpi as f32 / 96.;
        Self {
            dpi, scale,
            panel: ((784. * scale) as u32, (height as f32 * scale) as u32),
            pad: (BLUR_PAD as f32 * scale).ceil() as u32,
        }
    }

    fn art(self, mut paint: impl FnMut(f32, f32) -> Pixel) -> Image {
        let w = self.panel.0 + 2 * self.pad;
        let h = self.panel.1 + 2 * self.pad;
        Image {
            size: (w, h),
            pixels: (0..w * h).map(|i| {
                paint(((i % w) as f32 + 0.5 - self.pad as f32) / self.scale,
                      ((i / w) as f32 + 0.5 - self.pad as f32) / self.scale)
            }).collect(),
        }
    }

    fn at_dip(self, x: f32, y: f32) -> (u32, u32) {
        ((x * self.scale).round() as u32, (y * self.scale).round() as u32)
    }

    fn b(self) -> f32 { (self.panel.1 as f32 / self.scale * 0.421).min(44.) }
}

struct Rig {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    glass: glass_ps::GlassPs,
    archived: ID3D11PixelShader,
    map: ID3D11PixelShader,
}

impl Rig {
    fn new() -> Self {
        let (dev, ctx) = warp();
        let glass = glass_ps::GlassPs::new(&dev, &ctx).unwrap();
        let archived = glass.classic_fixture_shader(false).unwrap();
        let map = glass.classic_fixture_shader(true).unwrap();
        Self { dev, ctx, glass, archived, map }
    }

    fn draw(&self, frame: Frame, input: &Image, look: &glass_ps::Look) -> Image {
        render(&self.dev, &self.ctx, &self.glass, input, frame.panel, 0, frame.pad, frame.scale, look, None)
    }

    fn ink(&self, frame: Frame, input: &Image, look: &glass_ps::Look, ink: &glass_ps::SurfaceInk) -> Image {
        render(&self.dev, &self.ctx, &self.glass, input, frame.panel, 0, frame.pad, frame.scale, look, Some(ink))
    }

    fn fixture(&self, f: Frame, input: &Image, look: &glass_ps::Look, map: bool, margin: u32) -> Image {
        let size = (f.panel.0 + 2 * margin, f.panel.1 + 2 * margin);
        render_from(&self.dev, &self.ctx, &self.glass, input, size, |src, target| {
            self.glass.draw_classic_fixture(src, input.size, size, f.panel, margin, f.pad, CORNER_RADIUS,
                f.scale, look, target, if map { &self.map } else { &self.archived }).unwrap();
        })
    }
}

fn decode([yh, xl, xh, yl]: Pixel) -> [f32; 2] {
    let get = |hi, lo| (((hi as u16 * 256 + lo as u16) as f32 / 65535.) - 0.5) * 384.;
    [get(xh, xl), get(yh, yl)]
}

fn sample(map: &Image, f: Frame, x: f32, y: f32) -> [f32; 2] {
    let (x, y) = f.at_dip(x, y);
    decode(map.at(x, y))
}

fn amplitude(y: [u8; 4]) -> f32 {
    let y = y.map(f32::from);
    ((y[0] - y[2]).hypot(y[1] - y[3])) * 0.5
}

// Along a line of constant depth from the top, the old rim's qx component
// turns on abruptly at the radius of the *optical* rounded box. Measuring
// second differences of the x displacement away from the true contour
// isolates that optical join; it does not penalize the wanted steep
// historical refraction in the normal direction.
fn join_curvature(f: Frame, map: &Image, y_dip: f32) -> f32 {
    let (mid, y) = f.at_dip(f.b().max(CORNER_RADIUS), y_dip);
    let d = (3.0 * f.scale).ceil() as u32;
    ((mid - d)..=(mid + d)).map(|x| {
        let xm = decode(map.at(x - 1, y))[0];
        let xc = decode(map.at(x, y))[0];
        let xp = decode(map.at(x + 1, y))[0];
        (xm - 2. * xc + xp).abs() * f.scale * f.scale
    }).fold(0., f32::max)
}

fn map_stays_on_same_rails(f: Frame, baseline: &Image, candidate: &Image) {
    let (w, h) = f.panel;
    let x_inner = (80. * f.scale).ceil() as u32;
    for y in 0..h {
        for x in [x_inner, w / 2, w - 1 - x_inner] {
            assert_eq!(baseline.at(x, y), candidate.at(x, y), "straight rim or center source changed");
        }
    }
    for x in 0..w {
        assert_eq!(baseline.at(x, h / 2), candidate.at(x, h / 2), "side midpoint was changed");
    }
    // Symmetry and directions around the curve. Do not require a globally
    // positive Jacobian: WebView's steep signed normal reversal is the
    // requested shape, including on the straight edges.
    for i in 7..20 {
        let [x, y] = sample(candidate, f, i as f32, i as f32);
        assert!(x > 0. && y > 0.);
        let gap = (x - y).abs();
        // 1.03× center zoom moves toward a rectangular center, so x and y
        // differ even when the *rim contribution* points right down a diagonal.
        let center_zoom_gap = ((w - h) as f32 / (2. * f.scale)) * (1. - 1. / 1.03);
        assert!((gap - center_zoom_gap).abs() < 0.1);
    }
}

fn normalize_source_scale(map: &Image, x: u32, y: u32, axis: [f32; 2], scale: f32) -> f32 {
    let x0 = x & !1;
    let y0 = y & !1;
    let [xpx, xpy] = decode(map.at(x0 + 1, y));
    let [xmx, xmy] = decode(map.at(x0, y));
    let [ypx, ypy] = decode(map.at(x, y0 + 1));
    let [ymx, ymy] = decode(map.at(x, y0));
    let dx = [1. + (xpx - xmx) * scale, (xpy - xmy) * scale];
    let dy = [(ypx - ymx) * scale, 1. + (ypy - ymy) * scale];
    let nx = dx[0] * axis[0] + dx[1] * axis[1];
    let ny = dy[0] * axis[0] + dy[1] * axis[1];
    nx.hypot(ny).clamp(0.72, 5.)
}

fn match_softness(rig: &Rig, f: Frame, map: &Image, original: &glass_ps::Look, candidate: &glass_ps::Look) -> [f32; 4] {
    let (w, h) = f.panel;
    let (x_normal, y_normal) = f.at_dip(8., h as f32 / (2. * f.scale));
    let (x_corner, y_corner) = f.at_dip(10., 10.);
    let (x_tangent, y_tangent) = f.at_dip(w as f32 / (2. * f.scale), 3.);
    // The recorded WebView normal reversal also has a tangential near-zero
    // Jacobian at some corner points. This diagonal uses the regular,
    // non-singular radial direction; do not hide singularities with a
    // test that pretends a collapsed axis transmits a reference wave.
    let corner_normal = [std::f32::consts::FRAC_1_SQRT_2; 2];
    let x_axis = [1., 0.];
    let corner = normalize_source_scale(map, x_corner, y_corner, corner_normal, f.scale);
    let normal = normalize_source_scale(map, x_normal, y_normal, x_axis, f.scale);
    let band = 10.;
    let mut levels = [[0; 4]; 5];
    for phase in 0..4 {
        let mk = |axis: [f32; 2], rate: f32| f.art(|x, y| {
            let t = (axis[0] * x + axis[1] * y) / (band * rate) + phase as f32 * 0.25;
            let v = (119. + 71. * (t * std::f32::consts::TAU).sin()).round() as u8;
            [v, v, v, 255]
        });
        let xscene = mk(x_axis, 1. / original.zoom);
        let archive = rig.fixture(f, &xscene, original, false, 0);
        let refined = rig.draw(f, &xscene, candidate);
        levels[0][phase] = archive.at(x_tangent, y_tangent)[0];
        levels[1][phase] = refined.at(w / 2, h / 2)[0];
        assert_eq!(archive.at(w / 2, h / 2), refined.at(w / 2, h / 2), "center filter changed");
        levels[2][phase] = refined.at(x_tangent, y_tangent)[0];
        levels[3][phase] = rig.draw(f, &mk(x_axis, normal), candidate).at(x_normal, y_normal)[0];
        levels[4][phase] = rig.draw(f, &mk(corner_normal, corner), candidate).at(x_corner, y_corner)[0];
    }
    let [old, body, tangent, normal, corner] = levels.map(amplitude);
    assert!(old - body > 7., "archived sharp rim fixture lost its original behavior");
    assert!((tangent - body).abs() <= 9.0, "straight rim and body did not converge");
    assert!((normal - body).abs() <= 16.0, "normal rim filter differs materially: {normal:.1}/{body:.1}");
    assert!((corner - body).abs() <= 18.0, "corner rim filter differs materially: {corner:.1}/{body:.1}");
    [body, tangent, normal, corner]
}

fn scenery(f: Frame, grid: bool) -> Image {
    f.art(|x, y| {
        let x_rel = x / 784.;
        let y_rel = (y - 80.) / 320.;
        let wave = 0.22 * (x_rel * 6.1 - y_rel * 4.).sin()
            + 0.13 * (x_rel * 13.0 + y_rel * 5.0).cos();
        let blur = |x: f32, y: f32| (-(x * x + 2. * y * y) / 0.11).exp();
        let highlight = blur(x_rel - 0.68, y_rel - 0.1);
        let trough = blur(x_rel - 0.13, y_rel + 0.17);
        let g = |a: f32| (1.0 - (a.rem_euclid(22.) - 11.).abs() / 1.85).clamp(0., 1.);
        let lines = if grid { 0.18 * g(x).max(g(y)) } else { (x * 0.33 + y * 0.28).sin() * 0.043 };
        let v = |base: f32, lamp: f32, fell: f32| {
            ((base + wave + lamp * highlight - fell * trough + lines).clamp(0., 1.) * 255.).round() as u8
        };
        [v(0.57, 0.15, 0.21), v(0.35, 0.27, 0.19), v(0.27, 0.52, 0.21), 255]
    })
}

fn publish(rig: &Rig, f: Frame, folder: &std::path::Path, classic: &glass_ps::Look, gen738: &glass_ps::Look, legacy: glass_ps::Look) {
    let shade_pad = super::super::super::SHADOW_MARGIN;
    let shield = BLUR_PAD;
    for grid in [false, true] {
        let scene = scenery(f, grid);
        let old_crop = scenery(Frame { pad: shield, ..f }, grid);
        // Legacy used a monitor-adaptive wash. A settled 16×16 sample of
        // this authored still picks a reference wash, not a new live tint.
        let samples = (0..16).flat_map(|j| (0..16).map(move |i| (i, j))).map(|(i, j)| {
            old_crop.at(shield + (2 * i + 1) * f.panel.0 / 32, shield + (2 * j + 1) * f.panel.1 / 32)
        }).collect();
        let (tint, _, _) = webview_still(Image { pixels: samples, size: (16, 16) });
        let actual = rig.fixture(Frame { pad: shield, ..f }, &old_crop,
            &glass_ps::Look::clear(tint), false, shade_pad);
        let no_wash = rig.fixture(f, &scene, &legacy, false, 0);
        let g738 = rig.draw(f, &scene, gen738);
        let final_lens = rig.draw(f, &scene, classic);

        let (w, h) = actual.size;
        let final_sheet = image::RgbaImage::from_fn(w, 5 * h, |x, line| {
            let y = line % h;
            let inside = x >= shade_pad && x < w - shade_pad && y >= shade_pad && y < h - shade_pad;
            let stage = match line / h {
                1 => actual.at(x, y),
                2 if inside => no_wash.at(x - shade_pad, y - shade_pad),
                3 if inside => g738.at(x - shade_pad, y - shade_pad),
                4 if inside => final_lens.at(x - shade_pad, y - shade_pad),
                _ => [0; 4],
            };
            composite(stage, scene.at(x + f.pad - shade_pad, y + f.pad - shade_pad))
        });
        final_sheet.save(folder.join(format!("{}-{}dip.png",
            if grid { "signed-grid" } else { "wallpaper" }, (f.panel.1 as f32 / f.scale).round() as u32))).unwrap();
    }
}

#[test]
fn classic_webview_corner_warp_proof() {
    let rig = Rig::new();
    let legacy = glass_ps::Look { shadow: [0.; 3], ..glass_ps::Look::clear([0.; 4]) };
    let gpui = launcher_look(PanelBackground::Glass).unwrap();
    let candidate = profile_look(PanelBackground::Glass, LauncherOptics::ClassicCorner).unwrap();
    let out = std::env::var_os("NEX_TEST_CLASSIC_GLASS_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &out { std::fs::create_dir_all(dir).unwrap(); }
    let mut report = String::from(
        "Windows WARP and synthetic backgrounds only. Rows: source, historical WebView, \
        archived WebView untinted, #738, candidate.\n\
        The release/reference shader was identical in v3.5.2 and in the last WebView parent. \
        Straight-edge signed source offsets and center sample are unchanged; old normal reversal \
        is not claimed to be removed. Join curvature measures the tangent handoff only.\n");
    for dpi in [96, 120, 144] {
        for height in [64, 418] {
            let f = Frame::new(dpi, height);
            let flat = f.art(|_, _| [90, 90, 90, 255]);
            let map0 = rig.fixture(f, &flat, &legacy, true, 0);
            let map1 = rig.fixture(f, &flat, &candidate, true, 0);
            map_stays_on_same_rails(f, &map0, &map1);
            let before = join_curvature(f, &map0, 8.);
            let after = join_curvature(f, &map1, 8.);
            assert!(before >= 0.10 && after < 0.72 * before, "corner normal still has a sharp curvature seam: {before:.2} → {after:.2}");
            let amp = match_softness(&rig, f, &map1, &legacy, &candidate);

            // Exact historical static stroke away from the corner. Also
            // verify that skipping the historical wash doesn't introduce
            // a second label surface or change the material silhouette.
            let archived = rig.fixture(f, &flat, &legacy, false, 0);
            let draft = rig.draw(f, &flat, &candidate);
            let (w, h) = f.panel;
            for y in [0, 1, 2, h / 2, h - 1] {
                assert_eq!(archived.at(w / 2, y), draft.at(w / 2, y), "static light changed on a straight edge");
            }
            assert_eq!(draft.at(0, 0), [0; 4]);
            let ink = rig.glass.surface_ink(None).unwrap();
            let live = rig.ink(f, &flat, &candidate, &ink);
            assert_eq!(live.at(0, 0), [0; 4]);
            assert!(ink.tone().is_some());
            let row = format!("{}% {height} DIP: max x-join curvature {before:.3}→{after:.3}; 10-DIP tone modulation [body, tangential rim, normal rim, corner normal] = {amp:.1?}/255.\n", f.dpi * 100 / 96);
            eprint!("{row}");
            report.push_str(&row);
            if let Some(dir) = &out
                && dpi == 144 { publish(&rig, f, dir, &candidate, &gpui, legacy); }
        }
    }
    if let Some(dir) = &out { std::fs::write(dir.join("classic-optical-measurements.txt"), report).unwrap(); }
}

#[test]
fn classic_webview_live_held_ink_stays_legible_without_a_label_backing() {
    use glass_ps::InkTone;
    let rig = Rig::new();
    let look = profile_look(PanelBackground::Glass, LauncherOptics::ClassicCorner).unwrap();
    for (dpi, height) in [(96, 64), (120, 64), (144, 418)] {
        let f = Frame::new(dpi, height);
        for (initial, tone, scene_lo, scene_hi) in [
            (18_u8, InkTone::White, 126_u8, 246_u8),
            (240_u8, InkTone::Black, 6_u8, 122_u8),
        ] {
            let base = f.art(|_, _| [initial, initial, initial, 255]);
            let probe = rig.glass.surface_ink(None).unwrap();
            let lit = rig.ink(f, &base, &look, &probe);
            assert_eq!(probe.tone(), Some(tone));
            let center = (f.panel.0 / 2, f.panel.1 / 2);
            // Flat backdrop already suits the chosen ink: no interior wash.
            assert_eq!(lit.at(center.0, center.1), [initial, initial, initial, 255]);
            let flipped = f.art(|x, _| {
                let value = if (x / 29.).floor() as i32 % 2 == 0 { scene_lo } else { scene_hi };
                [value, value, value, 255]
            });
            let im = rig.ink(f, &flipped, &look, &probe);
            assert_eq!(probe.tone(), Some(tone));
            assert_eq!(im.at(0, 0), [0; 4]);
            let srgb = |x: f32| if x < 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
            let relative = |r, g, b| 0.2126 * srgb(r) + 0.7152 * srgb(g) + 0.0722 * srgb(b);
            let theme = Theme::for_mode(tone.mode()).optical_glass();
            let inset = (12. * f.scale).ceil() as u32;
            let mut worst = f32::INFINITY;
            for fg in [theme.text, theme.text_dim, theme.text_faint] {
                let ink_l = relative(fg.r, fg.g, fg.b);
                for y in (inset..f.panel.1 - inset).step_by(3) {
                    for x in (inset..f.panel.0 - inset).step_by(3) {
                        let [b, g, r, a] = im.at(x, y);
                        assert_eq!(a, 255);
                        let bg = relative(r as f32 / 255., g as f32 / 255., b as f32 / 255.);
                        worst = worst.min((ink_l.max(bg) + 0.05) / (ink_l.min(bg) + 0.05));
                    }
                }
            }
            assert!(worst >= 4.5, "{dpi} {height} {tone:?} standalone ink contrast {worst:.2}:1");
            eprintln!("Classic corner {dpi} DPI {height} DIP {tone:?}: held bare-ink minimum {worst:.2}:1");
        }
    }
}

fn in_visible_body(f: Frame, x: u32, y: u32) -> bool {
    // Keep both forward-difference neighbors inside the painted face.
    let qx = (((x as f32 + 0.5) - f.panel.0 as f32 * 0.5) / f.scale).abs()
        - (f.panel.0 as f32 * 0.5 / f.scale - CORNER_RADIUS);
    let qy = (((y as f32 + 0.5) - f.panel.1 as f32 * 0.5) / f.scale).abs()
        - (f.panel.1 as f32 * 0.5 / f.scale - CORNER_RADIUS);
    qx.max(0.).hypot(qy.max(0.)) + qx.max(qy).min(0.) - CORNER_RADIUS < -1.55 / f.scale
}

fn signed_minimum(f: Frame, map: &Image) -> (f32, usize) {
    let (mut min, mut folds) = (f32::INFINITY, 0);
    // Include straight sides and diagonal/corner joins at every DPI.
    for y in (1..f.panel.1 - 2).step_by(2) {
        for x in (1..f.panel.0 - 2).step_by(2) {
            if !in_visible_body(f, x, y) { continue; }
            let c = decode(map.at(x, y));
            let a = decode(map.at(x + 1, y));
            let b = decode(map.at(x, y + 1));
            let dx = [1. + (a[0] - c[0]) * f.scale, (a[1] - c[1]) * f.scale];
            let dy = [(b[0] - c[0]) * f.scale, 1. + (b[1] - c[1]) * f.scale];
            let det = dx[0] * dy[1] - dx[1] * dy[0];
            min = min.min(det);
            if det < 0. { folds += 1; }
        }
    }
    (min, folds)
}

fn stripe_crossings(f: Frame, map: &Image, stripe: f32) -> usize {
    let mut last = None;
    let mut hits = 0;
    let y = f.panel.1 / 2;
    for x in 1..=(f.b() * f.scale).floor() as u32 {
        let u = (x as f32 + 0.5) / f.scale + decode(map.at(x, y))[0];
        let above = u >= stripe;
        if last.is_some_and(|before| before != above) { hits += 1; }
        last = Some(above);
    }
    hits
}

#[test]
fn classic_webview_unfolded_shoulder_preserves_a_single_line_and_corner() {
    let rig = Rig::new();
    let historical = profile_look(PanelBackground::Glass, LauncherOptics::ClassicCorner).unwrap();
    let unfolded = profile_look(PanelBackground::Glass, LauncherOptics::ClassicUnfolded).unwrap();
    let archive = glass_ps::Look { shadow: [0.; 3], ..glass_ps::Look::clear([0.; 4]) };
    let output = std::env::var_os("NEX_TEST_CLASSIC_GLASS_DIR")
        .or_else(|| std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR")).map(std::path::PathBuf::from);
    if let Some(dir) = &output { std::fs::create_dir_all(dir).unwrap(); }
    let mut report = String::from("Synthetic only: signed source-map determinants and crossings (not apparent brightness).\n");
    for dpi in [96, 120, 144] {
        for height in [64, 418] {
            let f = Frame::new(dpi, height);
            let flat = f.art(|_, _| [103, 103, 103, 255]);
            let old = rig.fixture(f, &flat, &historical, true, 0);
            let new = rig.fixture(f, &flat, &unfolded, true, 0);
            let (before, count_before) = signed_minimum(f, &old);
            let (after, count_after) = signed_minimum(f, &new);
            assert!(before < -1. && count_before > 0, "missing historical fold");
            assert!(after > 0.10 && count_after == 0, "not enough signed corner margin ({dpi} DPI at {height} DIP): minimum {after}, {count_after} reversed samples");
            let stripe = f.b() * 0.90 + 392. * (1. - 1. / historical.zoom);
            let a = stripe_crossings(f, &old, stripe);
            let b = stripe_crossings(f, &new, stripe);
            assert_eq!((a, b), (2, 1), "one source stripe must not produce a second copy");
            let (w, h) = f.panel;
            // Center (zoom included) and analytic corner coverage stay exactly
            // on the same rails. Light and grading remain those of #741.
            assert_eq!(old.at(w / 2, h / 2), new.at(w / 2, h / 2));
            let q0 = rig.draw(f, &flat, &historical);
            let q1 = rig.draw(f, &flat, &unfolded);
            assert_eq!(q0.at(w / 2, h / 2), q1.at(w / 2, h / 2));
            assert!(q0.pixels.iter().zip(&q1.pixels).all(|(a, b)| a[3] == b[3]));
            assert_eq!(q1.at(0, 0)[3], 0);
            let [move_x, zero] = sample(&new, f, 3., height as f32 / 2.);
            let lateral = move_x - (392. - 3.) * (1. - 1. / unfolded.zoom);
            assert!(lateral >= 0.25 * f.b() && zero.abs() < 0.06, "visible inward bend was lost");
            let modulation = match_softness(&rig, f, &new, &archive, &unfolded);
            let row = format!("{}% {height} DIP: minimum signed J {before:.3} -> {after:.3}, reversed samples {count_before} -> {count_after}, key stripe crossings {a} -> {b}, early rim travel {lateral:.1} DIP, stripe modulation [body, rim tangent, rim normal, corner normal] {modulation:.1?}/255\n", dpi * 100 / 96);
            eprint!("{row}");
            report.push_str(&row);

            // Dark and bright scenes exercise the same production shader. The
            // colored registration line points out a duplicated source without
            // relying on a blur or ramp-contrast metric to infer its position.
            if let Some(dir) = &output {
                let mut sheet = image::RgbaImage::new(w, 6 * h);
                for (set, bright) in [false, true].into_iter().enumerate() {
                    let scene = f.art(|x, y| {
                        let line = |p: f32| (1. - (p.rem_euclid(23.) - 11.5).abs() / 1.1).max(0.);
                        let (floor, grid, wave, key) = if bright { (213., -71., 12., -112.) } else { (27., 62., 14., 116.) };
                        let bg = floor + grid * line(x).max(line(y)) + wave * ((x + 0.7 * y) * 0.067).sin();
                        let marker = key * (1. - (x - stripe).abs() / 2.4).max(0.);
                        let ch = |gain: f32| (bg + marker * gain).round().clamp(0., 255.) as u8;
                        [ch(0.36), ch(0.9), ch(0.2), 255]
                    });
                    let a = rig.draw(f, &scene, &historical);
                    let b = rig.draw(f, &scene, &unfolded);
                    for y in 0..h { for x in 0..w {
                        let back = scene.at(x + f.pad, y + f.pad);
                        sheet.put_pixel(x, (3 * set as u32) * h + y, composite([0; 4], back));
                        sheet.put_pixel(x, (3 * set as u32 + 1) * h + y, composite(a.at(x, y), back));
                        sheet.put_pixel(x, (3 * set as u32 + 2) * h + y, composite(b.at(x, y), back));
                    }}
                }
                sheet.save(dir.join(format!("classic-unfolded-{}pct-{height}dip.png", dpi * 100 / 96))).unwrap();
            }
        }
    }
    if let Some(dir) = &output {
        std::fs::write(dir.join("classic-unfolded-measurements.txt"), report).unwrap();
    }
}

fn located_source_line(f: Frame, map: &Image, stripe: f32) -> Vec<f32> {
    let y = f.panel.1 / 2;
    let range = 1..=(f.b() * f.scale).floor() as u32;
    let mut hits = Vec::new();
    let mut previous: Option<(f32, f32)> = None;
    for x in range {
        let screen = (x as f32 + 0.5) / f.scale;
        let source = screen + decode(map.at(x, y))[0];
        if let Some((left, old)) = previous
            && (old >= stripe) != (source >= stripe)
        {
            hits.push(left + (screen - left) * ((stripe - old) / (source - old)));
        }
        previous = Some((screen, source));
    }
    hits
}

#[test]
fn classic_webview_unfolded_expansion_keeps_a_fixed_line_single() {
    let rig = Rig::new();
    let look = profile_look(PanelBackground::Glass, LauncherOptics::ClassicUnfolded).unwrap();
    let old = profile_look(PanelBackground::Glass, LauncherOptics::ClassicCorner).unwrap();
    let dir = std::env::var_os("NEX_TEST_CLASSIC_GLASS_DIR")
        .or_else(|| std::env::var_os("NEX_TEST_SYNTHETIC_GLASS_DIR")).map(std::path::PathBuf::from);
    if let Some(dir) = &dir { std::fs::create_dir_all(dir).unwrap(); }
    // Placement holds the left and top of the client fixed on the same
    // work area. Use one screen-space source line throughout the sweep,
    // not the normalized test line that moves with each shoulder size.
    const STRIPE: f32 = 36.5;
    const HEIGHTS: [u32; 17] = [64, 68, 72, 76, 80, 84, 88, 92, 96, 100, 104, 108, 112, 124, 186, 272, 418];
    const STILLS: [u32; 7] = [64, 88, 104, 108, 186, 272, 418];
    let mut visual = image::RgbaImage::new(144 * 3, 96 * STILLS.len() as u32);
    let mut report = String::from("One fixed source line on expanded geometry, not a claim about live resizing.\n");
    for dpi in [96, 120, 144] {
        let scale = dpi as f32 / 96.;
        let mut last: Option<(u32, f32)> = None;
        let mut cap: Option<f32> = None;
        for height in HEIGHTS {
            let f = Frame {
                panel: ((784. * scale).round() as u32, (height as f32 * scale).round() as u32),
                ..Frame::new(dpi, height)
            };
            let scene = f.art(|x, y| {
                let grid = (1. - (x.rem_euclid(21.) - 10.5).abs()).max(0.)
                    .max((1. - (y.rem_euclid(21.) - 10.5).abs()).max(0.));
                let mark = (1. - (x - STRIPE).abs() / 2.3).max(0.);
                let wave = ((0.076 * x + 0.066 * y).sin() + 1.) * 13.;
                let mix = |g: f32| (39. + 22. * grid + wave + g * mark).round().clamp(0., 255.) as u8;
                [mix(54.), mix(141.), mix(20.), 255]
            });
            let map = rig.fixture(f, &scene, &look, true, 0);
            let (signed, folds) = signed_minimum(f, &map);
            assert!(signed > 0.10 && folds == 0, "{dpi} DPI {height} DIP shoulder={:.3}: {signed}", f.b());
            let marks = located_source_line(f, &map, STRIPE);
            assert_eq!(marks.len(), 1, "{dpi} DPI {height} DIP source marker {marks:?}");
            let x = marks[0];
            if let Some((last_height, before)) = last {
                // B grows smoothly until it reaches 44 at ~104.5 DIP. Limit
                // additional apparent motion between modeled resize events.
                assert!(x <= before + 0.10 && before - x <= 0.5 * (height - last_height) as f32 + 0.15,
                        "{dpi} DPI fixed-line step {last_height}->{height}: {before:.3}->{x:.3}");
            }
            if f.b() >= 44. {
                let settled = *cap.get_or_insert(x);
                assert!((x - settled).abs() < 0.08, "expanded shoulder still pumps after it is capped");
            }
            last = Some((height, x));

            let row = format!("{}% {height} DIP: B={:.3}, Jmin={signed:.3}, copies={}, screen x={x:.3} DIP\n",
                              dpi * 100 / 96, f.b(), marks.len());
            eprint!("{row}");
            report.push_str(&row);
            if dpi == 144 && dir.is_some()
                && let Some(i) = STILLS.iter().position(|h| *h == height)
            {
                let original = rig.draw(f, &scene, &old);
                let current = rig.draw(f, &scene, &look);
                for y in 0..96 {
                    for x in 0..144 {
                        let back = scene.at(x + f.pad, y + f.pad);
                        visual.put_pixel(x, i as u32 * 96 + y, composite([0; 4], back));
                        visual.put_pixel(x + 144, i as u32 * 96 + y, composite(original.at(x, y), back));
                        visual.put_pixel(x + 288, i as u32 * 96 + y, composite(current.at(x, y), back));
                    }
                }
            }
        }
    }
    if let Some(dir) = &dir {
        std::fs::write(dir.join("classic-unfolded-expansion-measurements.txt"), report).unwrap();
        visual.save(dir.join("classic-unfolded-expansion-150pct.png")).unwrap();
    }
}

// Same shader, 12-DIP contour and held ink actually used by the separate AppBar
// popup. Inputs are generated pixels; no WGC, HWND or monitor is opened.
#[test]
fn classic_webview_appbar_popover_follows_source_inside_rounded_sheet() {
    let rig = Rig::new();
    let look = super::super::classic_unfolded_look();
    for (dpi, size_dip) in [(96,(244,272)),(120,(308,254)),(144,(350,430))] {
        let scale = dpi as f32 / 96.;
        let panel = ((size_dip.0 as f32*scale).round() as u32,(size_dip.1 as f32*scale).round() as u32);
        // A maximized app may start exactly at the reserved work-area edge:
        // symmetric filter support then shrinks instead of sampling the bar.
        for pad in [0, (58.*scale).ceil() as u32] {
            let frame = Frame {dpi,scale,panel,pad};
            let input = frame.art(|x,_| {let v=if x< size_dip.0 as f32*0.5 {38} else {208};[v,v,v,255]});
            for tone in [glass_ps::InkTone::Black,glass_ps::InkTone::White] {
                let held = rig.glass.surface_ink(Some(tone)).unwrap();
                let img = render_from(&rig.dev,&rig.ctx,&rig.glass,&input,panel,|src,rtv| {
                    rig.glass.draw_with_surface_ink(src,None,input.size,panel,panel,0,pad,12.,scale,&look,rtv,Some(&held)).unwrap();
                });
                assert_eq!(img.at(0,0)[3],0);
                let left=img.at(panel.0/4,panel.1/2);
                let right=img.at(panel.0*3/4,panel.1/2);
                assert_eq!((left[3],right[3]),(255,255));
                assert!(right[1].saturating_sub(left[1])>=8, "{dpi} {pad}: {left:?} / {right:?}");
            }
        }
    }
}
