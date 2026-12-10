//! Launcher artwork shared across native result rows. Color PNGs retain the
//! WebView artwork; stroke icons come from the GPUI chrome asset source.

use std::{
    future::Future,
    sync::{Arc, OnceLock},
};

use gpui::{App, Asset, Image, ImageFormat, ImageSource, Img, RenderImage, Window, img};
use image::{Frame, ImageBuffer, Rgba, RgbaImage, imageops::FilterType};

use super::gpui_theme::ThemeMode;
use super::model::{OverlayRowRole, is_web_pin_target};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Artwork {
    Blank,
    ShowApps,
    Folder,
    Web,
    Command(&'static str),
    Cached,
}

impl Artwork {
    pub(super) fn for_row(role: OverlayRowRole, kind: &str, target: &str, command: &str) -> Self {
        if role == OverlayRowRole::Calculator {
            return Self::Blank;
        }
        if role == OverlayRowRole::ShowAllApps {
            return Self::ShowApps;
        }
        if kind == "folder" {
            return Self::Folder;
        }
        let web_target = is_web_pin_target(target)
            || target.eq_ignore_ascii_case("sysdm.cpl")
            || target
                .get(..12)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ms-settings:"));
        if web_target
            && (matches!(kind, "action" | "bookmark") || role == OverlayRowRole::QuickLaunch)
        {
            return Self::Web;
        }
        if kind == "action" {
            return Self::Command(match command {
                "clipboard" => "command-clipboard.svg",
                "logs" => "command-logs.svg",
                "config" | "settings" => "command-settings.svg",
                "update" => "command-update.svg",
                "uninstall" => "command-uninstall.svg",
                "folder" => "command-folder.svg",
                "create_folder" => "command-create_folder.svg",
                "file" => "command-file.svg",
                "create_file" => "command-create_file.svg",
                "url" | "web" => "command-web.svg",
                _ => "command-generic.svg",
            });
        }
        Self::Cached
    }

    pub(super) fn reads_path(self) -> bool {
        matches!(self, Self::Cached | Self::Web)
    }
}

macro_rules! png {
    ($name:literal) => {{
        static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
        IMAGE
            .get_or_init(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    include_bytes!(concat!("../../assets/gpui-icons/", $name, ".png")).to_vec(),
                ))
            })
            .clone()
    }};
}

pub(super) fn folder_image() -> Img {
    img(png!("folder"))
}

pub(super) fn file_image() -> Img {
    img(png!("file"))
}

pub(super) fn missing_image(mode: ThemeMode) -> Img {
    match mode {
        ThemeMode::Dark => img(png!("missing-light")),
        ThemeMode::Light => img(png!("missing-dark")),
    }
}

pub(super) fn web_image(mode: ThemeMode) -> Img {
    match mode {
        ThemeMode::Dark => img(png!("web-light")),
        ThemeMode::Light => img(png!("web-dark")),
    }
}

/// A D3D sprite samples the atlas linearly at a single level. The common
/// 64 -> 24 px shrink therefore skips thin strokes rather than averaging
/// all the contributing texels. Prepare the 100% list raster once on the
/// asset executor; larger icons keep their existing GPUI path.
pub(super) fn app_list_image(source: Arc<Image>) -> Img {
    img(ImageSource::from(
        move |window: &mut Window, cx: &mut App| {
            if window.scale_factor() == 1.0 {
                match window.use_asset::<ListRaster>(&source, cx) {
                    Some(Some(image)) => Some(Ok(image)),
                    Some(None) => source.clone().use_render_image(window, cx).map(Ok),
                    None => None,
                }
            } else {
                source.clone().use_render_image(window, cx).map(Ok)
            }
        },
    ))
}

pub(super) fn remove_icon_assets(source: Arc<Image>, cx: &mut App) {
    cx.remove_asset::<ListRaster>(&source);
    source.remove_asset(cx);
}

enum ListRaster {}

impl Asset for ListRaster {
    type Source = Arc<Image>;
    type Output = Option<Arc<RenderImage>>;

    fn load(
        source: Self::Source,
        _cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let pixels =
                image::load_from_memory_with_format(&source.bytes, image::ImageFormat::Png)
                    .ok()?
                    .into_rgba8();
            let mut pixels = downsample_app_icon(pixels, 24);
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2); // RenderImage takes straight-alpha BGRA.
            }
            Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)])))
        }
    }
}

fn downsample_app_icon(source: RgbaImage, slot: u32) -> RgbaImage {
    let (width, height) = source.dimensions();
    let longest = width.max(height);
    if longest <= slot || slot == 0 {
        return source; // Don't invent pixels for already-small native icons.
    }
    let scale = f64::from(slot) / f64::from(longest);
    let width_out = (f64::from(width) * scale).round().max(1.0) as u32;
    let height_out = (f64::from(height) * scale).round().max(1.0) as u32;
    // Filter RGB only where there is coverage: hidden RGB otherwise bleeds
    // into translucent edges and produces dark or colored fringes.
    let premul: ImageBuffer<Rgba<f32>, Vec<f32>> = ImageBuffer::from_fn(width, height, |x, y| {
        let [r, g, b, a] = source.get_pixel(x, y).0;
        let a = f32::from(a) / 255.0;
        Rgba([
            f32::from(r) / 255.0 * a,
            f32::from(g) / 255.0 * a,
            f32::from(b) / 255.0 * a,
            a,
        ])
    });
    // A low-pass triangle filter preserves coverage without introducing
    // the ringing a sharp reconstruction filter can add to tiny glyphs.
    let filtered = image::imageops::resize(&premul, width_out, height_out, FilterType::Triangle);
    let channel = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    ImageBuffer::from_fn(width_out, height_out, |x, y| {
        let [r, g, b, a] = filtered.get_pixel(x, y).0;
        if channel(a) == 0 {
            Rgba([0, 0, 0, 0])
        } else {
            Rgba([channel(r / a), channel(g / a), channel(b / a), channel(a)])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_small_list_icon_preserves_thin_strokes_and_ignores_hidden_rgb() {
        let source = RgbaImage::from_fn(64, 64, |x, _| {
            if x % 2 == 0 {
                Rgba([255, 80, 40, 255])
            } else {
                Rgba([0, 255, 255, 0])
            }
        });
        let icon = downsample_app_icon(source, 24);
        assert_eq!(icon.dimensions(), (24, 24));
        for pixel in icon.pixels() {
            assert_eq!(pixel.0[..3], [255, 80, 40]);
            assert!(
                (95..=160).contains(&pixel[3]),
                "thin alternating strokes should retain coverage, not alias"
            );
        }
    }

    #[test]
    fn gpui_small_list_icon_keeps_aspect_ratio_and_does_not_upscale() {
        let small = RgbaImage::from_pixel(12, 20, Rgba([80, 96, 100, 255]));
        assert_eq!(downsample_app_icon(small.clone(), 24), small);
        let wide = RgbaImage::from_pixel(96, 48, Rgba([80, 96, 100, 255]));
        assert_eq!(downsample_app_icon(wide, 24).dimensions(), (24, 12));
    }

    #[test]
    fn gpui_result_artwork_distinguishes_plain_folders_commands_and_web_rows() {
        use OverlayRowRole::{Calculator, Item, QuickLaunch, ShowAllApps};
        assert_eq!(
            Artwork::for_row(Calculator, "calculator", "", ""),
            Artwork::Blank
        );
        assert_eq!(
            Artwork::for_row(ShowAllApps, "app", "", ""),
            Artwork::ShowApps
        );
        assert_eq!(
            Artwork::for_row(Item, "folder", "C:\\", ""),
            Artwork::Folder
        );
        assert_eq!(
            Artwork::for_row(Item, "action", "", "create_folder"),
            Artwork::Command("command-create_folder.svg")
        );
        assert_eq!(
            Artwork::for_row(QuickLaunch, "", "MS-SETTINGS:display", ""),
            Artwork::Web
        );
        assert_eq!(
            Artwork::for_row(Item, "bookmark", "https://example.test", ""),
            Artwork::Web
        );
        assert_eq!(
            Artwork::for_row(Item, "app", "C:\\nex.exe", ""),
            Artwork::Cached
        );
    }
}
