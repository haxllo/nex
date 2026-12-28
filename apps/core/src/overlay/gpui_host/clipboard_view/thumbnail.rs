//! Rasterize the cover crop once per thumbnail and tile size. GPUI's Cover
//! paints a larger quad; a radius on that quad cannot round the clipped tile.
use super::*;
use gpui::{Asset, ImageCacheError};
use std::cell::RefCell;

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    source: Arc<gpui::Image>,
    width: u32,
    height: u32,
}

struct Crop;
impl Asset for Crop {
    type Source = Key;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(key: Key, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let mut reader = image::ImageReader::with_format(
                std::io::Cursor::new(&key.source.bytes),
                image::ImageFormat::Png,
            );
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(crate::clipboard_history::MAX_THUMBNAIL_DIM);
            limits.max_image_height = limits.max_image_width;
            limits.max_alloc = Some(4 << 20);
            reader.limits(limits);
            let pixels = reader.decode()?.into_rgba8();
            let (x, y, w, h) =
                layout::cover_crop(pixels.width(), pixels.height(), key.width, key.height);
            let mut cropped = if (w, h) == pixels.dimensions() {
                pixels
            } else {
                image::imageops::crop_imm(&pixels, x, y, w, h).to_image()
            };
            for pixel in cropped.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            Ok(Arc::new(RenderImage::new(vec![image::Frame::new(cropped)])))
        }
    }
}

type Painted = Rc<RefCell<Option<Arc<RenderImage>>>>;

#[derive(Default)]
pub(super) struct Crops {
    column: Option<f32>,
    images: HashMap<Key, Painted>,
}

impl Crops {
    pub(super) fn resize(&mut self, column: f32, cx: &mut Context<PanelSpike>) {
        if self.column != Some(column) {
            self.clear(cx);
            self.column = Some(column);
        }
    }

    pub(super) fn clear(&mut self, cx: &mut Context<PanelSpike>) {
        for (key, painted) in self.images.drain() {
            cx.remove_asset::<Crop>(&key);
            if let Some(image) = painted.borrow_mut().take() {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
        }
        self.column = None;
    }

    pub(super) fn tile(
        &mut self,
        source: Arc<gpui::Image>,
        width: f32,
        height: f32,
        radius: Pixels,
    ) -> AnyElement {
        let key = Key {
            source,
            width: width.round().max(1.) as u32,
            height: height.round().max(1.) as u32,
        };
        let painted = self.images.entry(key.clone()).or_default().clone();
        img(move |window: &mut Window, cx: &mut App| {
            let loaded = window.use_asset::<Crop>(&key, cx);
            if let Some(Ok(image)) = &loaded {
                let mut slot = painted.borrow_mut();
                if slot.is_none() {
                    *slot = Some(image.clone());
                }
            }
            loaded
        })
        .size_full()
        .rounded(radius)
        .object_fit(ObjectFit::Fill)
        .into_any_element()
    }
}
