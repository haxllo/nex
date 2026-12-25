//! A compositor thumbnail in the existing Dock picker, not a second window.
use super::{super::Theme, DockTarget};
use gpui::{AnyElement, canvas, div, prelude::*, px};
use std::rc::Rc;
use windows_sys::Win32::{
    Foundation::{RECT, SIZE},
    Graphics::Dwm::*,
    UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

// Five picker rows leave a 16:9 image below the caption at normal work heights.
pub(super) const ROWS: usize = 5;
pub(super) const WIDTH: f32 = 328.;

struct Thumbnail(isize);

impl Drop for Thumbnail {
    fn drop(&mut self) {
        unsafe {
            DwmUnregisterThumbnail(self.0);
        }
    }
}

#[derive(Default)]
pub(super) struct Preview {
    target: Option<DockTarget>,
    image: Option<Rc<Thumbnail>>,
}

impl Preview {
    pub(super) fn select(&mut self, target: DockTarget) {
        if self.target == Some(target) {
            return;
        }
        self.target = Some(target);
        self.image = None;
        let raw = super::HWND_NATIVE.load(super::Ordering::Acquire);
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(target.hwnd as _, &mut pid) };
        if (pid, thread) != (target.pid, target.thread) {
            return;
        }
        let mut id = 0;
        if unsafe { DwmRegisterThumbnail(raw as _, target.hwnd as _, &mut id) } >= 0 {
            self.image = Some(Rc::new(Thumbnail(id)));
        }
    }

    pub(super) fn render(
        &self,
        title: String,
        position: String,
        t: Theme,
        hidden: bool,
        opacity: f32,
    ) -> AnyElement {
        let image = self.image.as_ref().map(Rc::downgrade);
        let caption = div()
            .flex()
            .items_center()
            .h(px(30.))
            .flex_none()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(div().flex_none().text_color(t.text_dim).child(position));
        div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(12.))
            .pb(px(12.))
            .text_size(px(12.))
            .child(caption)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(t.text_dim)
                    .when(image.is_none(), |s| s.child("Preview unavailable"))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                // A retired GPUI frame must never keep a live preview registered.
                                let Some(image) = image.and_then(|weak| weak.upgrade()) else {
                                    return;
                                };
                                let scale = window.scale_factor();
                                let pixel = |p: gpui::Pixels| (f32::from(p) * scale).round() as i32;
                                let area = RECT {
                                    left: pixel(bounds.left()),
                                    top: pixel(bounds.top()),
                                    right: pixel(bounds.right()),
                                    bottom: pixel(bounds.bottom()),
                                };
                                image.paint(area, if hidden { 0. } else { opacity });
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            .into_any_element()
    }
}

impl Thumbnail {
    fn paint(&self, area: RECT, opacity: f32) {
        let mut source = SIZE::default();
        let ok = unsafe { DwmQueryThumbnailSourceSize(self.0, &mut source) } >= 0;
        let dest = fit(area, source);
        let mut props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE,
            ..Default::default()
        };
        if ok
            && opacity > 0.
            && let Some(rect) = dest
        {
            props.dwFlags |= DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY;
            props.rcDestination = rect;
            props.opacity = (opacity * 255.) as u8;
            props.fVisible = 1;
        }
        unsafe {
            DwmUpdateThumbnailProperties(self.0, &props);
        }
    }
}

fn fit(area: RECT, source: SIZE) -> Option<RECT> {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if w <= 0 || h <= 0 || source.cx <= 0 || source.cy <= 0 {
        return None;
    }
    let scale = (w as f64 / source.cx as f64)
        .min(h as f64 / source.cy as f64)
        .min(1.);
    let width = ((source.cx as f64 * scale).round() as i32).max(1);
    let height = ((source.cy as f64 * scale).round() as i32).max(1);
    let left = area.left + (w - width) / 2;
    let top = area.top + (h - height) / 2;
    Some(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn centers_landscape_portrait_and_small_sources_without_stretching() {
        let area = RECT {
            left: 10,
            top: 30,
            right: 410,
            bottom: 330,
        };
        let rect = |cx, cy| fit(area, SIZE { cx, cy }).map(|r| (r.left, r.top, r.right, r.bottom));
        assert_eq!(rect(1600, 800), Some((10, 80, 410, 280)));
        assert_eq!(rect(800, 1600), Some((135, 30, 285, 330)));
        assert_eq!(rect(100, 80), Some((160, 140, 260, 220)));
        assert_eq!(rect(0, 100), None);
        assert!(fit(RECT::default(), SIZE { cx: 100, cy: 100 }).is_none());
    }
}
