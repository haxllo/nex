//! Launcher artwork shared across native result rows. Color PNGs retain the
//! WebView artwork; stroke icons come from the GPUI chrome asset source.

use std::{
    cell::RefCell,
    future::Future,
    rc::Rc,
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

const SMALL_ICON_PX: u32 = 24;
const TILE_DIP: f32 = 36.0;
pub(super) const TILE_RADIUS_DIP: f32 = 8.0;

#[derive(Clone, Copy)]
pub(super) enum ArtworkSlot {
    CompactPin,
    SearchListApp,
    Detail,
    Tile,
}

impl ArtworkSlot {
    pub(super) fn size(self) -> f32 {
        match self {
            Self::Tile => TILE_DIP,
            _ => SMALL_ICON_PX as f32,
        }
    }

    fn uses_small_raster(self) -> bool {
        matches!(self, Self::CompactPin | Self::SearchListApp)
    }

    fn prefilters_small_at(self, scale: f32) -> bool {
        self.uses_small_raster() && scale == 1.0
    }

    /// A D3D sprite samples the atlas linearly at a single level; shrinking
    /// 64 -> 24 px that way skips thin strokes. Both small launcher surfaces
    /// share the prefiltered image in GPUI's asset cache.
    pub(super) fn cached_image(self, source: Arc<Image>, tile: &TileRasterSlot) -> Img {
        if matches!(self, Self::Tile) {
            return tile.image(source);
        }
        if !self.uses_small_raster() {
            return img(source);
        }
        img(ImageSource::from(
            move |window: &mut Window, cx: &mut App| {
                if self.prefilters_small_at(window.scale_factor()) {
                    match window.use_asset::<SmallIconRaster>(&source, cx) {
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
}

pub(super) fn remove_icon_assets(source: Arc<Image>, cx: &mut App) {
    cx.remove_asset::<SmallIconRaster>(&source);
    source.remove_asset(cx);
}

/// GPUI paints images at ceil(DIP × window scale) physical pixels. The tile must
/// not reuse a 36px bitmap on a 45px or 54px monitor.
fn tile_pixel_edge(scale: f32) -> u32 {
    (TILE_DIP * scale).ceil().max(1.0) as u32
}

// One current tile raster per cached source, not one retained for each display
// scale ever visited. Identical PNGs at the same size share GPUI's asset task.
#[derive(Default)]
pub(super) struct TileRasterSlot(Rc<RefCell<Option<TileVariant>>>);

struct TileVariant {
    edge: u32,
    painted: Option<Arc<RenderImage>>,
}

impl TileVariant {
    fn release(self, source: &Arc<Image>, cx: &mut App) {
        cx.remove_asset::<TileRaster>(&(source.clone(), self.edge));
        if let Some(image) = self.painted {
            // The current window can still be borrowed during eviction.
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }
}

impl TileRasterSlot {
    pub(super) fn release(&self, source: &Arc<Image>, cx: &mut App) {
        if let Some(variant) = self.0.borrow_mut().take() {
            variant.release(source, cx);
        }
    }

    fn image(&self, source: Arc<Image>) -> Img {
        let current = self.0.clone();
        img(move |window: &mut Window, cx: &mut App| {
            let edge = tile_pixel_edge(window.scale_factor());
            let mut current = current.borrow_mut();
            if current.as_ref().is_some_and(|v| v.edge != edge)
                && let Some(previous) = current.take()
            {
                previous.release(&source, cx);
            }
            let variant = current.get_or_insert(TileVariant {
                edge,
                painted: None,
            });
            if let Some(image) = &variant.painted {
                return Some(Ok(image.clone()));
            }
            match window.use_asset::<TileRaster>(&(source.clone(), edge), cx)? {
                Some(image) => {
                    variant.painted = Some(image.clone());
                    Some(Ok(image))
                }
                None => source.clone().use_render_image(window, cx).map(Ok),
            }
        })
    }
}

enum TileRaster {}
impl Asset for TileRaster {
    type Source = (Arc<Image>, u32);
    type Output = Option<Arc<RenderImage>>;

    fn load(
        (source, edge): Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let pixels =
                image::load_from_memory_with_format(&source.bytes, image::ImageFormat::Png)
                    .ok()?
                    .into_rgba8();
            Some(render_icon(grid_icon_pixels(pixels, edge)))
        }
    }
}

/// Keep the WebView's object-fit: contain inside a square. GPUI rounds the
/// painted image quad, not a parent's overflow mask. Centering into a square
/// means the radius clips the slot, not the ends of a wide or tall logo.
fn grid_icon_pixels(source: RgbaImage, edge: u32) -> RgbaImage {
    let image = downsample_app_icon(source, edge);
    let (w, h) = image.dimensions();
    if w == h {
        return image;
    }
    let side = w.max(h);
    let mut square = RgbaImage::new(side, side);
    image::imageops::replace(
        &mut square,
        &image,
        i64::from((side - w) / 2),
        i64::from((side - h) / 2),
    );
    square
}

fn render_icon(mut pixels: RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2); // RenderImage takes straight-alpha BGRA.
    }
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

enum SmallIconRaster {}

impl Asset for SmallIconRaster {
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
            Some(render_icon(downsample_app_icon(pixels, SMALL_ICON_PX)))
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
    fn gpui_compact_pins_and_list_apps_share_prefilter_size_only_at_100_percent() {
        use ArtworkSlot::{CompactPin, Detail, SearchListApp, Tile};

        for slot in [CompactPin, SearchListApp] {
            assert_eq!(slot.size(), 24.0);
            assert!(slot.prefilters_small_at(1.0));
            assert!(!slot.prefilters_small_at(1.25));
            assert!(!slot.prefilters_small_at(1.5));
        }
        assert_eq!(Detail.size(), 24.0);
        assert_eq!(Tile.size(), 36.0);
        assert!(!Detail.prefilters_small_at(1.0));
        assert!(!Tile.prefilters_small_at(1.0));
    }

    #[test]
    fn gpui_grid_icon_uses_painted_pixel_footprint_at_each_dpi() {
        for (scale, edge) in [
            (1.0, 36),
            (1.125, 41),
            (1.25, 45),
            (1.5, 54),
            (1.75, 63),
            (2.0, 72),
        ] {
            assert_eq!(tile_pixel_edge(scale), edge);
        }
    }

    #[test]
    fn gpui_grid_icon_preserves_diagonal_coverage_and_flat_detail_at_each_dpi() {
        let ink = Rgba([225, 32, 97, 255]);
        let source = RgbaImage::from_fn(
            64,
            64,
            |x, y| {
                if x <= y { ink } else { Rgba([0, 255, 0, 0]) }
            },
        );
        for scale in [1.0, 1.25, 1.5] {
            let side = tile_pixel_edge(scale);
            let result = grid_icon_pixels(source.clone(), side);
            assert_eq!(result.dimensions(), (side, side));
            for y in 2..side - 2 {
                // Continuous partial coverage on the silhouette; no translucent
                // haze in the flat interior and no hidden green in the fringe.
                let edge = result.get_pixel(y, y);
                assert!(
                    (128..255).contains(&edge[3]),
                    "scale={scale}, y={y}: {edge:?}"
                );
                assert_eq!(edge.0[..3], ink.0[..3]);
                assert_eq!(result.get_pixel(y - 2, y), &ink);
                assert_eq!(result.get_pixel(y + 2, y)[3], 0);
            }
        }
    }

    #[test]
    fn gpui_grid_icon_centers_non_square_art_and_does_not_invent_resolution() {
        let ink = Rgba([90, 40, 199, 255]);
        let small = RgbaImage::from_pixel(12, 6, ink);
        let result = grid_icon_pixels(small, 54);
        assert_eq!(result.dimensions(), (12, 12));
        for (y, row) in result.rows().enumerate() {
            assert!(row.into_iter().all(|p| {
                if (3..9).contains(&y) {
                    *p == ink
                } else {
                    p[3] == 0
                }
            }));
        }
        // Center the wide/tall art away from the rounded ends of the slot.
        for (w, h) in [(100, 50), (50, 100)] {
            let padded = grid_icon_pixels(RgbaImage::from_pixel(w, h, ink), 36);
            assert_eq!(padded.dimensions(), (36, 36));
            assert_eq!(padded.get_pixel(0, 0)[3], 0);
            assert_eq!(padded.pixels().filter(|p| p[3] == 255).count(), 36 * 18);
        }
    }

    #[test]
    fn gpui_small_icon_preserves_thin_strokes_and_ignores_hidden_rgb() {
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
    fn gpui_small_icon_keeps_aspect_ratio_and_does_not_upscale() {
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
