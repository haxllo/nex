//! Generated scenes only. The real GPU readback here is the same 1×1
//! binary category used by the worker, never a desktop or an image readback.
use super::*;
use crate::overlay::gpui_theme::Theme;
use glass_ps::{InkTone, SurfaceInk};
use std::time::{Duration, Instant};

fn wait_hint(shader: &glass_ps::GlassPs, ink: &SurfaceInk) -> InkTone {
    let t = Instant::now();
    loop {
        if let Some(hint) = shader.poll_ink_probe(ink).unwrap() { return hint; }
        assert!(t.elapsed() < Duration::from_secs(2), "GPU binary vote did not complete");
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct Rig {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    shader: glass_ps::GlassPs,
    look: glass_ps::Look,
    panel: (u32, u32),
    pad: u32,
    scale: f32,
}

impl Rig {
    fn new(dpi: u32) -> Self {
        let (device, ctx) = warp();
        let shader = glass_ps::GlassPs::new(&device, &ctx).unwrap();
        let look = super::super::profile_look(PanelBackground::Glass, super::super::LauncherOptics::ClassicCorner).unwrap();
        let scale = dpi as f32 / 96.;
        let panel = ((784. * scale) as u32, (142. * scale) as u32);
        Self { device, ctx, shader, look, panel, pad: (BLUR_PAD as f32 * scale).ceil() as u32, scale }
    }

    fn scene(&self, mut paint: impl FnMut(f32, f32) -> u8) -> Image {
        let (w, h) = self.panel;
        let sw = w + 2 * self.pad;
        let sh = h + 2 * self.pad;
        let pixels = (0..sw * sh).map(|i| {
            let x = (i % sw) as f32 - self.pad as f32;
            let y = (i / sw) as f32 - self.pad as f32;
            let v = paint(x / w as f32, y / h as f32);
            [v, v, v, 255]
        }).collect();
        Image { size: (sw, sh), pixels }
    }

    fn draw(&self, src: &Image, ink: &SurfaceInk) -> Image {
        render(&self.device, &self.ctx, &self.shader, src, self.panel, 0, self.pad,
            self.scale, &self.look, Some(ink))
    }

    fn center(&self, im: &Image) -> Pixel { im.at(self.panel.0 / 2, self.panel.1 / 2) }

    fn assert_readable(&self, im: &Image, ink: InkTone) -> f32 {
        let theme = Theme::for_mode(ink.mode()).optical_glass();
        let srgb = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let luminance = |[r,g,b]: [f32;3]| 0.2126 * srgb(r) + 0.7152 * srgb(g) + 0.0722 * srgb(b);
        let mut worst = f32::INFINITY;
        let inset = (12. * self.scale).ceil() as u32;
        for fg in [theme.text, theme.text_dim, theme.text_faint] {
            let l = luminance([fg.r,fg.g,fg.b]);
            for y in (inset..self.panel.1 - inset).step_by(3) {
                for x in (inset..self.panel.0 - inset).step_by(3) {
                    let [b,g,r,a] = im.at(x, y);
                    assert_eq!(a, 255);
                    let bg = luminance([r as f32 / 255.,g as f32 / 255.,b as f32 / 255.]);
                    let ratio = (l.max(bg) + 0.05) / (l.min(bg) + 0.05);
                    worst = worst.min(ratio);
                }
            }
        }
        assert!(worst >= 4.5, "{ink:?} bare label contrast {worst:.2}:1");
        worst
    }
}

#[test]
fn classic_webview_palette_recovers_dark_pixels_without_a_new_capture_or_tint() {
    for dpi in [96, 120, 144] {
        let r = Rig::new(dpi);
        let bright = r.scene(|_, _| 239);
        let dark = r.scene(|_, _| 13);
        let polarity = r.shader.surface_ink(None).unwrap();
        let first = r.draw(&bright, &polarity);
        assert_eq!(polarity.tone(), Some(InkTone::Black));
        assert_eq!(r.center(&first), [239, 239, 239, 255]);

        // This is what the old permanent latch did on the dark scene.
        let interim = r.draw(&dark, &polarity);
        assert!(r.center(&interim)[0] > 100);
        let min = r.assert_readable(&interim, InkTone::Black);
        r.shader.queue_ink_probe(&polarity).unwrap();
        assert_eq!(wait_hint(&r.shader, &polarity), InkTone::White);
        assert_eq!(polarity.tone(), Some(InkTone::Black), "GPU hint committed prematurely");
        // Repaint the same cached GPU material after the real state machine
        // would confirm its cover; the unit gate test checks that receipt.
        let corrected = render_from(&r.device, &r.ctx, &r.shader, &dark, r.panel, |_, target| {
            r.shader.redraw_retained(target, InkTone::White).unwrap();
        });
        assert_eq!(r.center(&corrected), [13, 13, 13, 255], "dark compatibility lift lingered");
        assert_eq!(corrected.at(0, 0), [0; 4], "corner gained a second surface");
        let min_white = r.assert_readable(&corrected, InkTone::White);
        polarity.set_tone(InkTone::White);
        let same = r.draw(&dark, &polarity);
        assert_eq!(same.pixels, corrected.pixels, "retained scene differs from normal live draw");
        eprintln!("{dpi} DPI dark reversal: before handoff {}/255; after {}/255; bare ink {min:.2}/{min_white:.2}:1",
            r.center(&interim)[0], r.center(&corrected)[0]);
    }
}

#[test]
fn classic_webview_palette_preserves_the_dark_majority_and_holds_the_ambiguous_band() {
    let r = Rig::new(120);
    let mostly_dark = r.scene(|x, _| if x < 0.64 { 18 } else { 241 });
    let rgb = r.shader.surface_ink(None).unwrap();
    let scene = r.draw(&mostly_dark, &rgb);
    assert_eq!(rgb.tone(), Some(InkTone::White));
    assert_eq!(r.center(&scene), [18, 18, 18, 255]);
    r.assert_readable(&scene, InkTone::White);

    let ambiguous = r.scene(|x, _| if x < 0.34 { 79 } else { 190 });
    for hold in [InkTone::White, InkTone::Black] {
        rgb.set_tone(hold);
        let pane = r.draw(&ambiguous, &rgb);
        r.assert_readable(&pane, hold);
        r.shader.queue_ink_probe(&rgb).unwrap();
        assert_eq!(wait_hint(&r.shader, &rgb), hold);
    }
    let light = r.scene(|_, _| 196);
    rgb.set_tone(InkTone::White);
    r.draw(&light, &rgb);
    r.shader.queue_ink_probe(&rgb).unwrap();
    assert_eq!(wait_hint(&r.shader, &rgb), InkTone::Black);
}
