//! The window may have its own verified Desktop Acrylic backdrop. The small
//! illustrations describe the draft; they never capture the screen or report
//! Explorer state.
use super::model::{Page, Values};
use crate::config::PanelBackground;
use crate::overlay::gpui_chrome::glyph;
use crate::overlay::gpui_theme::{Theme, ThemeMode};
use gpui::{AnyElement, div, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba};

pub(super) const MIN_SIZE: (f32, f32) = (580., 408.);
pub(super) const DEFAULT_SIZE: (f32, f32) = (736., 560.);
pub(super) const PREVIEW_WIDTH: f32 = 200.;
pub(super) const BODY_GAP: f32 = 32.;
pub(super) const NAV_HEIGHT: f32 = 52.;
pub(super) const FOOTER_HEIGHT: f32 = 56.;

pub(super) fn initial_size(width: f32, height: f32) -> (f32, f32) {
    // Leave space for window decorations and the desktop edges at high DPI.
    (
        (width - 48.).clamp(MIN_SIZE.0, DEFAULT_SIZE.0),
        (height - 108.).clamp(MIN_SIZE.1, DEFAULT_SIZE.1),
    )
}

pub(super) struct Layout {
    pub gutter: f32,
    pub preview: bool,
}

impl Layout {
    pub fn new(page: Page, width: f32, height: f32) -> Self {
        // Keep long lines and the action column in reach when maximized.
        let gutter = if width < 720. { 20. } else { ((width - 880.) / 2.).max(24.) };
        let preview = page == Page::Desktop && width >= 720. && height >= 490.;
        Self { gutter, preview }
    }
}

pub(super) fn palette(mode: ThemeMode) -> Theme {
    let base = Theme::for_mode(mode);
    match mode {
        ThemeMode::Light => Theme {
            bg_opaque: rgb(0xfcfcfd),
            bg_raised: rgb(0xf5f6f8),
            text: rgb(0x191d25),
            text_dim: rgb(0x566070),
            text_faint: rgb(0x7c848e),
            focus: rgb(0x2259bd),
            sel: rgb(0xe9f0ff),
            hover: rgb(0xebeef3),
            pressed: rgb(0xdde2eb),
            border_strong: rgb(0xcfd4dc),
            divider: rgb(0xe3e6eb),
            track: rgb(0x737e8c),
            accent: rgb(0x202530),
            accent_fg: rgb(0xffffff),
            ..base
        },
        ThemeMode::Dark => Theme {
            bg_opaque: rgb(0x191b20),
            bg_raised: rgb(0x202329),
            text: rgb(0xf2f4f8),
            text_dim: rgb(0xb1b8c5),
            text_faint: rgb(0x858c99),
            focus: rgb(0x9abbff),
            sel: rgb(0x263959),
            hover: rgb(0x2c3038),
            pressed: rgb(0x383e48),
            border_strong: rgb(0x434853),
            divider: rgb(0x30343d),
            track: rgb(0x727a88),
            accent: rgb(0xe5e9ef),
            accent_fg: rgb(0x191b20),
            ..base
        },
    }
}

/// Tint only the substrate. Controls, illustrations, focus rings, and the
/// action footer keep their own opaque fills and are never group-faded.
pub(super) fn appearance(mode: ThemeMode, acrylic: bool) -> (Theme, gpui::Rgba) {
    let mut t = palette(mode);
    if !acrylic {
        return (t, t.bg_opaque);
    }
    match mode {
        ThemeMode::Light => {
            t.text_dim = rgb(0x404755);
            t.focus = rgb(0x174998);
        }
        ThemeMode::Dark => {
            t.text_dim = rgb(0xc7ced9);
            t.focus = rgb(0xacc9ff);
        }
    };
    // The framed Settings backdrop is already tinted by DWM, unlike the
    // direct host brush behind the borderless overlays.
    (t, if mode == ThemeMode::Light { rgba(0xffffff60) } else { rgba(0x0f12185c) })
}

fn wallpaper() -> gpui::Background {
    linear_gradient(
        145.,
        linear_color_stop(rgb(0xb2d8f5), 0.),
        linear_color_stop(rgb(0x46568c), 1.),
    )
}

pub(super) fn desktop_preview(v: Values, t: Theme) -> AnyElement {
    let bar = div().h(px(16.)).w_full().flex().items_center().gap(px(5.)).px(px(8.))
        .when(v.bar_enabled, |bar| bar.bg(t.bg_opaque)
            .child(glyph("brand.svg", 9., t.text))
            .child(div().flex_1())
            .child(glyph("bar-wifi.svg", 9., t.text))
            .child(glyph("bar-sound.svg", 9., t.text)));
    let launcher = div().w(px(124.)).h(px(21.)).rounded(px(6.)).bg(t.bg_opaque)
        .flex().items_center().gap(px(6.)).px(px(7.))
        .child(glyph("search.svg", 10., t.text_dim))
        .child(div().w(px(46.)).h(px(3.)).rounded(px(2.)).bg(t.border_strong));
    let dock = div().h(px(26.)).when(v.dock_enabled, |area| {
        area.flex().items_center().child(if v.dock_auto_hide {
            div().w(px(48.)).h(px(4.)).rounded(px(2.)).bg(t.bg_opaque)
        } else {
            let mut strip = div().h(px(20.)).px(px(6.)).rounded(px(6.))
                .flex().items_center().gap(px(6.)).bg(t.bg_opaque)
                .child(glyph("show-apps.svg", 11., t.text));
            for tone in [0x7ba7de, 0x65a8a2, 0xe6a46a, 0x948ac7] {
                strip = strip.child(div().size(px(10.)).rounded(px(3.)).bg(rgb(tone)));
            }
            strip
        })
    });
    div().flex().flex_col().flex_shrink_0().w(px(PREVIEW_WIDTH)).pt(px(69.)).gap(px(8.))
        .child(div().h(px(142.)).rounded(px(12.)).overflow_hidden().bg(wallpaper())
            .flex().flex_col().items_center().justify_between()
            .child(bar).child(launcher).child(dock))
        .child(div().text_size(px(12.)).text_color(t.text_dim).text_center().child("Layout preview"))
        .into_any_element()
}

/// Material samples are schematic, never DWM previews or additional windows.
pub(super) fn swatch(material: PanelBackground) -> AnyElement {
    use PanelBackground::*;
    let layer = match material {
        Black => rgb(0x17191e),
        White => rgb(0xffffff),
        Acrylic => rgba(0xe9f1ffbf),
        Glass => rgba(0xe9f1ff46),
    };
    let line = if material == Black { rgb(0x626872) } else { rgb(0x74849d) };
    div().w_full().h(px(40.)).rounded(px(5.)).bg(wallpaper())
        .flex().items_center().justify_center().px(px(12.))
        .child(div().h(px(20.)).w_full().flex().items_center().gap(px(5.)).px(px(6.))
            .rounded(px(5.)).bg(layer).border_1().border_color(rgba(0xffffff62))
            .child(glyph("search.svg", 9., line))
            .child(div().flex_1().max_w(px(39.)).h(px(3.)).rounded(px(2.)).bg(line)))
        .into_any_element()
}

#[cfg(test)]
mod gpui_settings_studio_tests {
    use super::*;
    use gpui::Rgba;

    #[test]
    fn prefer_a_roomy_window_but_only_show_preview_with_room_for_every_control() {
        assert_eq!(initial_size(1280., 720.), DEFAULT_SIZE);
        assert_eq!(initial_size(628., 516.), MIN_SIZE);
        assert_eq!(initial_size(800., 600.), (736., 492.));
        for (w, h, preview) in [
            (736., 560., true), (720., 490., true), (719., 560., false),
            (736., 489., false), (580., 408., false), (1920., 1080., true),
        ] {
            for page in Page::ALL {
                let layout = Layout::new(page, w, h);
                assert_eq!(layout.preview, preview && page == Page::Desktop);
                let reserved = if layout.preview { PREVIEW_WIDTH + BODY_GAP } else { 0. };
                let body = w - layout.gutter * 2. - reserved;
                assert!(body >= 440. && body <= 880.);
                if page == Page::Launcher { assert!(body >= 540.); }
                assert!(h - NAV_HEIGHT - FOOTER_HEIGHT >= 300.);
            }
        }
    }

    fn luminance(c: Rgba) -> f32 {
        let channel = |s: f32| if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) };
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn acrylic_tints_the_sheet_not_the_controls() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let (_, solid) = appearance(mode, false);
            let (t, sheet) = appearance(mode, true);
            assert_eq!(solid.a, 1.);
            assert!(sheet.a > 0. && sheet.a < 1.);
            for control in [t.bg_opaque, t.bg_raised, t.sel, t.hover, t.pressed] {
                assert_eq!(control.a, 1.);
                assert!(contrast(t.text_dim, control) >= 4.5);
                assert!(contrast(t.focus, control) >= 3.);
            }
        }
    }

    #[test]
    fn local_focus_and_labels_contrast_on_both_surfaces() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let t = palette(mode);
            for bg in [t.bg_opaque, t.bg_raised, t.sel, t.hover, t.pressed] {
                assert!(contrast(t.focus, bg) >= 3.);
                assert!(contrast(t.text_dim, bg) >= 4.5);
            }
            assert!(contrast(t.accent, t.accent_fg) >= 4.5);
        }
    }
}
