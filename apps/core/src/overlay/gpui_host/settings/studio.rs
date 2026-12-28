//! The window may have its own verified Desktop Acrylic backdrop. The small
//! illustrations describe the draft; they never capture the screen or report
//! Explorer state.
use super::model::{Page, Values};
use crate::config::PanelBackground;
use crate::overlay::gpui_chrome::glyph;
use crate::overlay::gpui_theme::{Theme, ThemeMode};
use gpui::{AnyElement, div, prelude::*, px, rgb, rgba};

pub(super) const MIN_SIZE: (f32, f32) = (580., 408.);
pub(super) const DEFAULT_SIZE: (f32, f32) = (912., 608.);
pub(super) const PREVIEW_WIDTH: f32 = 164.;
pub(super) const RAIL: f32 = 196.;
pub(super) const NAV_HEIGHT: f32 = 52.;
pub(super) const HEADER_HEIGHT: f32 = 60.;
pub(super) const FOOTER_HEIGHT: f32 = 56.;

pub(super) fn tab_width(page: Page) -> f32 {
    match page {
        Page::Desktop => 112.,
        Page::Appearance => 134.,
        Page::Launcher => 118.,
        Page::Search | Page::Folders => 102.,
    }
}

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
    pub sidebar: bool,
}

impl Layout {
    pub fn new(page: Page, width: f32, height: f32) -> Self {
        // Keep long lines and the action column in reach when maximized.
        let sidebar = width >= 784.;
        let content = width - if sidebar { RAIL } else { 0. };
        let gutter = ((content - 760.) / 2.).max(if sidebar { 24. } else { 20. });
        let preview = sidebar && page == Page::Desktop && height >= 520.;
        Self { gutter, preview, sidebar }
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

/// Windows owns the material and its inherent tonal response. Do not add
/// an opaque or tinted GPUI sheet. Controls, focus and the action footer
/// keep their own fills and are never group-faded.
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
    (t, rgba(0))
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
            let mut strip = div().h(px(20.)).px(px(7.)).rounded_full()
                .flex().items_center().gap(px(6.)).bg(t.bg_opaque)
                .child(glyph("show-apps.svg", 11., t.text));
            for tone in [0x7ba7de, 0x65a8a2, 0xe6a46a, 0x948ac7] {
                strip = strip.child(div().size(px(10.)).rounded(px(3.)).bg(rgb(tone)));
            }
            div().flex().items_center().gap(px(4.)).child(strip)
                .child(div().h(px(20.)).px(px(6.)).rounded_full().bg(t.bg_opaque)
                    .flex().items_center().gap(px(3.))
                    .child(glyph("bar-wifi.svg", 9., t.text))
                    .child(glyph("bar-sound.svg", 9., t.text)))
        })
    });
    div().flex().flex_col().flex_shrink_0().w(px(PREVIEW_WIDTH)).pb(px(16.)).gap(px(8.))
        .child(div().h(px(106.)).rounded(px(12.)).overflow_hidden()
            .bg(if t.mode == ThemeMode::Dark { rgb(0x455573) } else { rgb(0xb6cce2) })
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
    div().w_full().h(px(40.)).rounded(px(5.)).bg(rgb(0x8096ab))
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
        assert_eq!(initial_size(800., 600.), (752., 492.));
        assert!(Page::ALL.into_iter().map(tab_width).sum::<f32>() <= MIN_SIZE.0);
        // 13-DIP DM Sans Semibold advances rounded up, with the focus
        // ring, border, padding, icon, gaps and unsaved marker present.
        let chrome = 8. + 2. + 12. + 15. + 12. + 5.;
        for (page, text) in Page::ALL.into_iter().zip([53., 77., 59., 44., 47.]) {
            assert!(tab_width(page) >= chrome + text);
        }
        for (w, h, preview) in [
            (912., 608., true), (784., 520., true), (783., 560., false),
            (736., 489., false), (580., 408., false), (1920., 1080., true),
        ] {
            for page in Page::ALL {
                let layout = Layout::new(page, w, h);
                assert_eq!(layout.preview, preview && page == Page::Desktop);
                let reserved = if layout.sidebar { RAIL } else { 0. };
                let body = w - layout.gutter * 2. - reserved;
                assert!(body >= 440. && body <= 880.);
                if page == Page::Launcher { assert!(body >= 540.); }
                // At least four 52-DIP rows with a dirty draft on a small display.
                assert!(h - NAV_HEIGHT - HEADER_HEIGHT - FOOTER_HEIGHT >= 4. * 52.);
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
    fn acrylic_does_not_add_a_sheet_or_fade_the_controls() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let (_, solid) = appearance(mode, false);
            let (t, sheet) = appearance(mode, true);
            assert_eq!(solid.a, 1.);
            assert_eq!(sheet.a, 0.);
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
                // Focus is also the label ink on selected tabs and results.
                assert!(contrast(t.focus, bg) >= 4.5);
                assert!(contrast(t.text_dim, bg) >= 4.5);
            }
            assert!(contrast(t.accent, t.accent_fg) >= 4.5);
        }
    }
}
