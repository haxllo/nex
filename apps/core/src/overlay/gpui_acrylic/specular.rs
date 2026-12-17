//! Lighting for Clear Glass, not a desktop displacement shader. Host backdrop
//! brushes cannot be transformed. Their unmodified color comes through a
//! lighter blur; only this small, inset perimeter receives light and shade.
use super::Sheet;
use windows::{
    UI::{Color, Composition::{Compositor, VisualCollection}},
    core::Result,
};
use windows_numerics::Vector2;

#[derive(Clone, Copy)]
struct Stroke {
    inset: f32,
    width: f32,
    tone: u8,
    alpha: [u8; 4],
}

fn strokes(dpi: u32) -> [Stroke; 3] {
    let scale = dpi as f32 / 96.;
    let hair = (0.70 * scale).max(1.);
    [
        // Paired glint and inner shade stay legible on both black and white.
        // Broad reflection fades into the body within the first few DIPs.
        Stroke { inset: 2.6 * scale, width: 2.4 * scale, tone: 255, alpha: [26, 8, 0, 13] },
        Stroke { inset: hair * 1.6, width: hair, tone: 0, alpha: [14, 26, 45, 34] },
        Stroke { inset: hair * 0.5, width: hair, tone: 255, alpha: [147, 68, 24, 91] },
    ]
}

pub(super) fn insert(
    c: &Compositor,
    children: &VisualCollection,
    size: Vector2,
    sheet: Sheet,
    radius: f32,
    dpi: u32,
) -> Result<()> {
    let visual = c.CreateShapeVisual()?;
    visual.SetSize(size)?;
    let shapes = visual.Shapes()?;
    for line in strokes(dpi) {
        let d = line.inset;
        let w = sheet.w as f32 - 2. * d;
        let h = sheet.h as f32 - 2. * d;
        if w <= line.width || h <= line.width { continue; }
        let r = (radius - d).max(0.).min(w.min(h) * 0.5);
        let rect = c.CreateRoundedRectangleGeometry()?;
        rect.SetOffset(Vector2 { X: sheet.x as f32 + d, Y: sheet.y as f32 + d })?;
        rect.SetSize(Vector2 { X: w, Y: h })?;
        rect.SetCornerRadius(Vector2 { X: r, Y: r })?;
        let shape = c.CreateSpriteShapeWithGeometry(&rect)?;
        let light = c.CreateLinearGradientBrush()?;
        light.SetStartPoint(Vector2 { X: 0.14, Y: 0. })?;
        light.SetEndPoint(Vector2 { X: 0.86, Y: 1. })?;
        let stops = light.ColorStops()?;
        for (at, a) in [0., 0.37, 0.73, 1.].into_iter().zip(line.alpha) {
            let v = line.tone;
            stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(at,
                Color { A: a, R: v, G: v, B: v })?)?;
        }
        shape.SetStrokeBrush(&light)?;
        shape.SetStrokeThickness(line.width)?;
        // No fill: a white, black or accent sheet would obscure the body.
        shapes.Append(&shape)?;
    }
    children.InsertAtTop(&visual)
}

#[cfg(test)]
mod gpui_clear_glass_tests {
    use super::*;

    #[test]
    fn perimeter_stays_inside_the_silhouette_at_all_supported_dpi() {
        for dpi in [96, 120, 144, 168, 192, 288, 384] {
            let lines = strokes(dpi);
            assert!(lines.iter().any(|s| s.tone == 0));
            assert!(lines.iter().any(|s| s.tone == 255));
            for s in lines {
                assert!(s.inset >= s.width * 0.5);
                assert!(s.inset + s.width * 0.5 < 4.0 * dpi as f32 / 96.);
                assert_ne!(s.alpha[0], s.alpha[2]);
            }
        }
    }
}
