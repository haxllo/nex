//! Resize straight-alpha artwork without mixing colors from transparent pixels.
//! The source remains in its original color space. The temporary view associates
//! each sample with its coverage; only the destination is converted back.
use image::{GenericImageView, Rgba, RgbaImage, imageops::FilterType};

struct Associated<'a>(&'a RgbaImage);

// imageops clamps f32 outputs to [0, 1]. Leave headroom for Lanczos lobes:
// clamping overshooting alpha *before* division would brighten a solid edge.
const HEADROOM: f32 = 0.5;

impl GenericImageView for Associated<'_> {
    type Pixel = Rgba<f32>;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    #[inline]
    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        let [r, g, b, a] = self.0.get_pixel(x, y).0;
        let alpha = f32::from(a) * (HEADROOM / 255.0);
        let weight = alpha * (1.0 / 255.0);
        Rgba([
            f32::from(r) * weight,
            f32::from(g) * weight,
            f32::from(b) * weight,
            alpha,
        ])
    }
}

pub(super) fn resize_with_coverage(
    source: &RgbaImage,
    width: u32,
    height: u32,
    filter: FilterType,
) -> RgbaImage {
    // A view avoids allocating a source-sized RGBA float buffer for large logos.
    let resized = image::imageops::resize(&Associated(source), width, height, filter);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    RgbaImage::from_fn(width, height, |x, y| {
        let [r, g, b, a] = resized.get_pixel(x, y).0;
        let alpha = byte(a / HEADROOM);
        if alpha == 0 {
            Rgba([0, 0, 0, 0])
        } else {
            Rgba([byte(r / a), byte(g / a), byte(b / a), alpha])
        }
    })
}
