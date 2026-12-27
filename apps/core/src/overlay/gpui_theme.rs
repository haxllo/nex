//! GPUI design tokens ported from `apps/core/assets/style.css` (#527).
//!
//! The CSS defines 67 custom properties across four variants: the default
//! dark theme, `html[data-theme="light"]`, and `html.glass-native.glass-light`
//! / `-dark` overrides. This module carries the semantic set the panel views
//! need, in the two base modes; glass-ink mixing (the `color-mix(...)` rules
//! against `--glass-ink`) stays dynamic and is applied by the glass-aware
//! view code rather than baked into a constant.
//!
//! Keep every value traceable to its CSS name in the field docs.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{App, Pixels, Rgba, px};

use crate::config::PanelBackground;

use super::model::Theme as SystemTheme;

/// Typography family shared by native surfaces, plus launcher metrics in DIPs.
pub(super) struct LauncherType;

impl LauncherType {
    pub(super) fn family() -> &'static str {
        if DM_SANS_AVAILABLE.load(Ordering::Relaxed) { "DM Sans" } else { "Segoe UI" }
    }
    /// Segoe Fluent Icons (Windows 11) or its Windows 10 fallback Segoe MDL2
    /// Assets. Used for the quick-settings pill and panel so they carry the
    /// exact Windows glyphs Smooth uses, including Ethernet E839.
    pub(super) fn icons_family() -> &'static str {
        if FLUENT_ICONS_AVAILABLE.load(Ordering::Relaxed) {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        }
    }
    pub(super) const QUERY_SIZE: f32 = 22.0;
    pub(super) const QUERY_LINE: f32 = 28.0;
    pub(super) const ROW_TITLE_SIZE: f32 = 14.0;
    pub(super) const ROW_TITLE_LINE: f32 = 20.0;
    pub(super) const ROW_SUBTITLE_SIZE: f32 = 12.0;
    pub(super) const ROW_SUBTITLE_LINE: f32 = 16.0;
    pub(super) const TILE_SIZE: f32 = 13.0;
    pub(super) const TILE_LINE: f32 = 16.0;
}

static DM_SANS_AVAILABLE: AtomicBool = AtomicBool::new(false);
static FLUENT_ICONS_AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Register real static weights on each GPUI text system before creating windows.
/// DirectWrite borrows these buffers; keep them in the executable.
pub(super) fn initialize_launcher_typography(cx: &App) {
    const FACES: [&[u8]; 4] = [
        include_bytes!("../../../assets/fonts/DM-Sans/DMSans-Regular.ttf"),
        include_bytes!("../../../assets/fonts/DM-Sans/DMSans-Medium.ttf"),
        include_bytes!("../../../assets/fonts/DM-Sans/DMSans-SemiBold.ttf"),
        include_bytes!("../../../assets/fonts/DM-Sans/DMSans-Bold.ttf"),
    ];
    let text = cx.text_system();
    let registered = match text.add_fonts(FACES.into_iter().map(Cow::Borrowed).collect()) {
        Ok(()) => text.all_font_names().iter().any(|name| name.eq_ignore_ascii_case("DM Sans")),
        Err(error) => {
            eprintln!("Could not register DM Sans with GPUI: {error}");
            false
        }
    };
    if registered {
        DM_SANS_AVAILABLE.store(true, Ordering::Relaxed);
    }
    let family = if registered { "DM Sans" } else { "Segoe UI" };
    crate::logging::info(&format!("[gpui] UI font: {family}"));

    // The quick panel uses the system Segoe Fluent Icons glyph set. GPUI
    // usually enumerates system fonts already; if not, load the installed
    // font file explicitly so E839 and the other Fluent glyphs never fall
    // back to a missing-glyph box.
    let has_fluent = |cx: &App| {
        cx.text_system()
            .all_font_names()
            .iter()
            .any(|name| name.eq_ignore_ascii_case("Segoe Fluent Icons"))
    };
    let mut icons = has_fluent(cx);
    if !icons {
        for path in [
            r"C:\Windows\Fonts\SegoeIcons.ttf",
            r"C:\Windows\Fonts\segmdl2.ttf",
        ] {
            if let Ok(bytes) = std::fs::read(path)
                && cx
                    .text_system()
                    .add_fonts(vec![Cow::Owned(bytes)])
                    .is_ok()
                && has_fluent(cx)
            {
                icons = true;
                break;
            }
        }
    }
    FLUENT_ICONS_AVAILABLE.store(icons, Ordering::Relaxed);
    crate::logging::info(&format!(
        "[gpui] Quick icons: {}",
        LauncherType::icons_family()
    ));
}

const fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

const fn ink(a: f32) -> Rgba {
    rgba8(255, 255, 255, a)
}

const fn shade(a: f32) -> Rgba {
    rgba8(0, 0, 0, a)
}

const fn hex(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 24) & 0xff) as f32 / 255.0,
        g: ((v >> 16) & 0xff) as f32 / 255.0,
        b: ((v >> 8) & 0xff) as f32 / 255.0,
        a: (v & 0xff) as f32 / 255.0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    /// Match WebView's opaque palette precedence. The environment override
    /// remains available only for explicit renderer comparisons.
    pub(super) fn for_panel(
        background: PanelBackground,
        system: SystemTheme,
        comparison_override: Option<Self>,
    ) -> Self {
        comparison_override.unwrap_or_else(|| match background {
            PanelBackground::Black => Self::Dark,
            PanelBackground::White => Self::Light,
            PanelBackground::Glass | PanelBackground::Acrylic => match system {
                SystemTheme::Light => Self::Light,
                SystemTheme::Dark => Self::Dark,
            },
        })
    }
}

/// Motion tokens: `--dur-fast`, `--dur`, `--dur-slow`, `--ease`, `--ease-out`.
/// Control points are kept verbatim from the CSS for now; map them onto GPUI
/// easing functions when the first animated view lands.
#[derive(Clone, Copy)]
pub(crate) struct Motion {
    pub fast: Duration,
    pub base: Duration,
    pub slow: Duration,
    /// cubic-bezier(0.2, 0.8, 0.2, 1)
    pub ease: [f32; 4],
    /// cubic-bezier(0.16, 1, 0.3, 1)
    pub ease_out: [f32; 4],
}

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub mode: ThemeMode,

    // Surfaces
    pub bg: Rgba,
    pub bg_opaque: Rgba,
    pub bg_raised: Rgba,
    pub panel_surface: Rgba,

    // Text
    pub text: Rgba,
    pub text_dim: Rgba,
    pub text_faint: Rgba,
    pub text_select: Rgba,

    // Accent
    pub accent: Rgba,
    pub accent_fg: Rgba,

    // Lines
    pub border: Rgba,
    pub border_strong: Rgba,
    pub divider: Rgba,

    // Panel chrome
    pub panel_edge: Rgba,
    pub panel_glint: Rgba,
    pub panel_highlight: Rgba,
    pub panel_reflection: Rgba,

    // Interaction states
    pub hover: Rgba,
    pub hover_strong: Rgba,
    pub pressed: Rgba,
    pub sel: Rgba,
    pub sel_border: Rgba,
    pub focus: Rgba,

    // Semantics
    pub danger: Rgba,
    pub danger_border: Rgba,
    pub danger_wash: Rgba,

    // Small parts
    pub icon_bg: Rgba,
    pub kbd_bg: Rgba,
    pub track: Rgba,
    pub scrollbar_thumb: Rgba,

    // Geometry
    pub r_xs: Pixels,
    pub r_sm: Pixels,
    pub r_md: Pixels,
    pub r_lg: Pixels,
    pub r_xl: Pixels,
    pub radius: Pixels,
    pub row_radius: Pixels,
    pub pad_x: Pixels,

    pub motion: Motion,
    pub font_mono: &'static str,
}

impl Theme {
    /// Readable secondary labels on tinted result rows and keyboard pills.
    pub(crate) fn secondary_label(&self) -> Rgba {
        self.text_dim
    }

    /// The search field has a one-pixel focus border over opaque surfaces.
    pub(crate) fn search_focus_border(&self) -> Rgba {
        match self.mode {
            ThemeMode::Dark => self.focus,
            ThemeMode::Light => Rgba {
                a: 0.65,
                ..self.text_dim
            },
        }
    }

    /// A faint neutral hairline, not a frame. The shadow provides most of
    /// the separation on light surfaces; leave just enough edge for black.
    pub(crate) fn acrylic_edge() -> Rgba { hex(0x7d_7d_7d_72) }

    /// Let the verified composition layer do the separation. No fixed
    /// black, white or accent wash over Windows' own backdrop; only the
    /// foreground ink changes. Local hover and focus fills remain.
    pub(crate) fn desktop_acrylic(self) -> Self {
        let mut theme = self.with_glass_ink(0.9);
        theme.panel_surface.a = 0.0;
        theme
    }


    /// The presented optical sheet owns the entire material and silhouette.
    /// Labels and symbols share the chosen ink; ordinary text paints no fill.
    pub(crate) fn optical_glass(self) -> Self {
        let mut t = self.with_glass_ink(1.);
        t.panel_surface.a = 0.;
        t.border.a = 0.;
        t
    }

    /// Glass surface opacity: `--glass-thin` (44% of `--bg-opaque`).
    pub(crate) fn glass_thin(&self) -> Rgba {
        let mut color = self.bg_opaque;
        color.a = 0.44;
        color
    }

    /// `--glass-regular`: 52% of `--bg-opaque`.
    pub(crate) fn glass_regular(&self) -> Rgba {
        let mut color = self.bg_opaque;
        color.a = 0.52;
        color
    }

    /// The light scrim a sheet paints while its verified optical frame is on
    /// the way. Clear glass has no tint of its own, so this only bridges the
    /// frame or two before the material lands; an opaque or dark fill here
    /// is what read as the Dock flashing black.
    pub(crate) fn glass_pending(&self) -> Rgba {
        let mut color = self.bg_opaque;
        color.a = 0.25;
        color
    }

    /// `--glass-thick`: 64% of `--bg-opaque`.
    pub(crate) fn glass_thick(&self) -> Rgba {
        let mut color = self.bg_opaque;
        color.a = 0.64;
        color
    }

    /// The pending optical Glass surface: its first verified frame has not
    /// landed yet, so neither the scrim nor any ink is painted. The desktop
    /// stays visible until the lens frame and its scene-voted ink arrive
    /// together, instead of flashing a scrim or a guessed foreground first.
    pub(crate) fn pending_glass(mut self) -> Self {
        let mut theme = self.with_glass_ink(1.);
        theme.panel_surface.a = 0.;
        for color in [
            &mut theme.bg,
            &mut theme.bg_raised,
            &mut theme.text,
            &mut theme.text_dim,
            &mut theme.text_faint,
            &mut theme.text_select,
            &mut theme.accent,
            &mut theme.accent_fg,
            &mut theme.border,
            &mut theme.border_strong,
            &mut theme.divider,
            &mut theme.panel_edge,
            &mut theme.panel_glint,
            &mut theme.panel_highlight,
            &mut theme.panel_reflection,
            &mut theme.hover,
            &mut theme.hover_strong,
            &mut theme.pressed,
            &mut theme.sel,
            &mut theme.sel_border,
            &mut theme.focus,
            &mut theme.danger,
            &mut theme.danger_border,
            &mut theme.danger_wash,
            &mut theme.icon_bg,
            &mut theme.kbd_bg,
            &mut theme.track,
            &mut theme.scrollbar_thumb,
        ] {
            color.a = 0.;
        }
        theme
    }

    /// Applies the runtime `--glass-ink` the way the CSS `color-mix` rules do:
    /// text moves toward white on dark glass and toward black on light glass,
    /// with dim and faint text mixed at 90% and 85% of the ink.
    pub(crate) fn with_glass_ink(mut self, amount: f32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        let target = match self.mode {
            ThemeMode::Dark => rgba8(255, 255, 255, 1.0),
            ThemeMode::Light => rgba8(0, 0, 0, 1.0),
        };
        self.text = mix(self.text, target, amount);
        self.text_dim = mix(self.text_dim, target, amount * 0.9);
        self.text_faint = mix(self.text_faint, target, amount * 0.85);
        self
    }
}

/// One transition per optical sheet. Drop the previous palette immediately
/// on fallback, so the next placement starts with its own accepted vote.
#[derive(Default)]
pub(crate) struct InkTransition {
    last: Option<Theme>,
    from: Option<(Theme, Instant)>,
}

impl InkTransition {
    pub(crate) fn sample(&mut self, target: &mut Theme, live: bool, now: Instant) -> bool {
        if !live {
            *self = Self::default();
            return false;
        }
        if let Some(last) = self.last && last.mode != target.mode {
            self.from = Some((last, now));
        }
        if let Some((start, since)) = self.from {
            let progress = now.duration_since(since).div_duration_f32(target.motion.base);
            if progress >= 1. {
                self.from = None;
            } else {
                let t = progress * progress * (3. - 2. * progress);
                macro_rules! blend {
                    ($($field:ident),+) => {$(
                        target.$field = mix(start.$field, target.$field, t);
                    )+};
                }
                blend!(text, text_dim, text_faint, text_select, accent, accent_fg,
                    border_strong, divider, hover, hover_strong, pressed, sel, sel_border,
                    focus, danger, danger_border, danger_wash, icon_bg, kbd_bg, track,
                    scrollbar_thumb, bg, bg_opaque, bg_raised);
            }
        }
        self.last = Some(*target);
        self.from.is_some()
    }

    pub(crate) fn active(&self) -> bool { self.from.is_some() }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_opaque_panel_palette_overrides_system_theme() {
        for system in [SystemTheme::Light, SystemTheme::Dark] {
            assert_eq!(
                ThemeMode::for_panel(PanelBackground::Black, system, None),
                ThemeMode::Dark
            );
            assert_eq!(
                ThemeMode::for_panel(PanelBackground::White, system, None),
                ThemeMode::Light
            );
        }
    }

    #[test]
    fn gpui_translucent_panel_fallback_follows_the_system_palette() {
        for background in [PanelBackground::Glass, PanelBackground::Acrylic] {
            assert_eq!(
                ThemeMode::for_panel(background, SystemTheme::Light, None),
                ThemeMode::Light
            );
            assert_eq!(
                ThemeMode::for_panel(background, SystemTheme::Dark, None),
                ThemeMode::Dark
            );
        }
    }

    #[test]
    fn gpui_explicit_comparison_palette_remains_pinned() {
        assert_eq!(
            ThemeMode::for_panel(
                PanelBackground::Black,
                SystemTheme::Dark,
                Some(ThemeMode::Light)
            ),
            ThemeMode::Light
        );
        assert_eq!(
            ThemeMode::for_panel(
                PanelBackground::White,
                SystemTheme::Light,
                Some(ThemeMode::Dark)
            ),
            ThemeMode::Dark
        );
    }

    #[test]
    fn optical_transition_keeps_the_sheet_clear_and_resets_on_fallback() {
        let mut fade = InkTransition::default();
        let now = Instant::now();
        let dark = Theme::for_mode(ThemeMode::Dark).optical_glass();
        let light = Theme::for_mode(ThemeMode::Light).optical_glass();
        let mut frame = dark;
        assert!(!fade.sample(&mut frame, true, now));
        for step in 0..=2 {
            frame = light;
            let active = fade.sample(&mut frame, true, now + light.motion.base * step / 2);
            assert_eq!(active, step < 2);
            assert_eq!(frame.panel_surface.a, 0.);
            assert_eq!(frame.text, mix(dark.text, light.text, step as f32 / 2.));
        }
        assert!(!fade.sample(&mut frame, false, now));
        frame = dark;
        assert!(!fade.sample(&mut frame, true, now));
        assert_eq!(frame.text, dark.text);
    }

    #[test]
    fn mix_interpolates_between_endpoints() {
        let black = rgba8(0, 0, 0, 1.0);
        let white = rgba8(255, 255, 255, 1.0);
        let mid = mix(black, white, 0.5);
        assert!((mid.r - 0.5).abs() < 1e-6);
        assert!((mid.g - 0.5).abs() < 1e-6);
        assert_eq!(mix(black, white, 0.0), black);
        assert_eq!(mix(black, white, 1.0), white);
    }

    // WCAG 2.2 relative luminance for sRGB. Measure color pairs (not
    // antialiased glyphs, dynamic glass ink, or a composited desktop).
    // https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html
    fn relative_luminance(color: Rgba) -> f64 {
        assert_eq!(color.a, 1.0, "contrast requires an opaque final color");
        fn linear(channel: f32) -> f64 {
            let channel = f64::from(channel);
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn over_opaque(top: Rgba, backdrop: Rgba) -> Rgba {
        assert_eq!(backdrop.a, 1.0, "test backdrop must be opaque");
        // Source-over in sRGB for the declared token colors; this is a
        // deterministic token model, not a readback of the live renderer.
        Rgba {
            a: 1.0,
            ..mix(backdrop, top, top.a)
        }
    }

    fn assert_contrast(
        mode: ThemeMode,
        role: &str,
        foreground: Rgba,
        background: Rgba,
        minimum: f64,
    ) {
        let foreground = relative_luminance(foreground);
        let background = relative_luminance(background);
        let ratio = (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05);
        assert!(
            ratio >= minimum,
            "{mode:?} {role}: {ratio:.2}:1 falls below {minimum}:1"
        );
    }

    #[test]
    fn opaque_panel_text_contrast_stays_readable() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::for_mode(mode);
            let pairs = [
                ("search query", theme.text, theme.bg),
                ("search placeholder", theme.text_faint, theme.bg),
                (
                    "selected search text",
                    theme.text,
                    over_opaque(theme.text_select, theme.bg),
                ),
                ("panel status text", theme.text_faint, theme.bg_raised),
                ("tooltip text", theme.text_dim, theme.bg_raised),
            ];
            for (role, foreground, background) in pairs {
                assert_contrast(mode, role, foreground, background, 4.5);
            }

            for row in [
                theme.bg,
                over_opaque(theme.hover, theme.bg_raised),
                over_opaque(theme.sel, theme.bg_raised),
            ] {
                assert_contrast(mode, "result title", theme.text, row, 4.5);
                assert_contrast(mode, "result subtitle", theme.secondary_label(), row, 4.5);
                assert_contrast(
                    mode,
                    "result pill label",
                    theme.secondary_label(),
                    over_opaque(theme.kbd_bg, row),
                    4.5,
                );
            }
        }
    }

    #[test]
    fn search_focus_border_stands_out_against_opaque_adjacent_surfaces() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::for_mode(mode);
            for backing in [theme.bg, theme.bg_raised] {
                let border = over_opaque(theme.search_focus_border(), backing);
                assert_contrast(mode, "search focus against field", border, theme.bg, 3.0);
                assert_contrast(
                    mode,
                    "search focus against panel",
                    border,
                    theme.bg_raised,
                    3.0,
                );
            }
        }
    }

    #[test]
    fn acrylic_hairline_stays_subtle_on_flat_black_and_white() {
        for backdrop in [hex(0x00_00_00_ff), hex(0xff_ff_ff_ff)] {
            let line = over_opaque(Theme::acrylic_edge(), backdrop);
            let backdrop_l = relative_luminance(backdrop);
            let line_l = relative_luminance(line);
            let ratio = (line_l.max(backdrop_l) + 0.05) / (line_l.min(backdrop_l) + 0.05);
            // This tests a decorative edge, not text or a focus indicator.
            assert!((1.65..2.).contains(&ratio), "edge contrast {ratio:.2}");
        }
    }

    #[test]
    fn live_optics_uses_shared_ink_without_any_label_or_panel_background() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let base = Theme::for_mode(mode);
            let optical = base.optical_glass();
            assert_eq!(optical.panel_surface.a, 0.);
            assert_eq!(optical.border.a, 0.);
            assert_eq!(optical.mode, mode);
            // Controls maintain a distinct hover/selection/focus signal.
            assert_eq!(optical.hover, base.hover);
            assert_eq!(optical.sel, base.sel);
            assert_eq!(optical.focus, base.focus);
        }
    }

    #[test]
    fn desktop_acrylic_uses_no_decorative_wash_and_strengthens_ink() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let base = Theme::for_mode(mode);
            let live = base.desktop_acrylic();
            assert_eq!(live.panel_surface.a, 0.0);
            assert_eq!(live.bg_opaque, base.bg_opaque);
            assert_eq!(live.bg_raised, base.bg_raised);
            let foreground = match mode {
                ThemeMode::Light => live.text.r < base.text.r,
                ThemeMode::Dark => live.text.r > base.text.r,
            };
            assert!(foreground);
            assert_eq!(live.hover, base.hover);
            assert_eq!(live.focus, base.focus);
            assert_eq!(live.search_focus_border().a, base.search_focus_border().a);
        }
    }

    #[test]
    fn glass_ink_zero_keeps_base_and_one_reaches_target() {
        let base = Theme::for_mode(ThemeMode::Dark);
        assert_eq!(base.with_glass_ink(0.0).text, base.text);
        assert_eq!(base.with_glass_ink(1.0).text, rgba8(255, 255, 255, 1.0));
    }
}

impl Theme {
    pub(crate) fn for_mode(mode: ThemeMode) -> Self {
        let motion = Motion {
            fast: Duration::from_millis(80),
            base: Duration::from_millis(140),
            slow: Duration::from_millis(200),
            ease: [0.2, 0.8, 0.2, 1.0],
            ease_out: [0.16, 1.0, 0.3, 1.0],
        };
        match mode {
            ThemeMode::Dark => Self {
                mode,
                bg: hex(0x12_12_12_ff),
                bg_opaque: hex(0x12_12_12_ff),
                bg_raised: hex(0x1b_1b_1b_ff),
                panel_surface: hex(0x12_12_12_ff),
                text: hex(0xc8_c8_c8_ff),
                text_dim: hex(0xb0_b0_b0_ff),
                text_faint: hex(0x88_88_88_ff),
                text_select: ink(0.22),
                accent: hex(0xed_ed_ed_ff),
                accent_fg: hex(0x12_12_12_ff),
                border: ink(0.08),
                border_strong: ink(0.13),
                divider: ink(0.07),
                panel_edge: ink(0.10),
                panel_glint: ink(0.06),
                panel_highlight: ink(0.10),
                panel_reflection: ink(0.03),
                hover: ink(0.045),
                hover_strong: ink(0.075),
                pressed: ink(0.12),
                sel: ink(0.085),
                sel_border: ink(0.035),
                focus: ink(0.38),
                danger: hex(0xe0_6a_6a_ff),
                danger_border: rgba8(224, 106, 106, 0.30),
                danger_wash: rgba8(224, 106, 106, 0.09),
                icon_bg: ink(0.06),
                kbd_bg: ink(0.06),
                track: ink(0.12),
                scrollbar_thumb: ink(0.20),
                r_xs: px(4.0),
                r_sm: px(6.0),
                r_md: px(8.0),
                r_lg: px(10.0),
                r_xl: px(12.0),
                radius: px(8.0),
                row_radius: px(8.0),
                pad_x: px(16.0),
                motion,
                font_mono: "ui-monospace, Cascadia Mono, Consolas, monospace",
            },
            ThemeMode::Light => Self {
                mode,
                bg: hex(0xfa_fa_fa_ff),
                bg_opaque: hex(0xfa_fa_fa_ff),
                bg_raised: hex(0xff_ff_ff_ff),
                panel_surface: hex(0xfa_fa_fa_ff),
                text: hex(0x37_37_37_ff),
                text_dim: hex(0x52_52_52_ff),
                text_faint: hex(0x73_73_73_ff),
                text_select: shade(0.14),
                accent: hex(0x17_17_17_ff),
                accent_fg: hex(0xfa_fa_fa_ff),
                border: shade(0.08),
                border_strong: shade(0.12),
                divider: shade(0.065),
                panel_edge: shade(0.09),
                panel_glint: ink(0.25),
                panel_highlight: ink(0.65),
                panel_reflection: ink(0.03),
                hover: shade(0.035),
                hover_strong: shade(0.055),
                pressed: shade(0.09),
                sel: shade(0.06),
                sel_border: shade(0.04),
                focus: shade(0.32),
                danger: hex(0xb4_34_2f_ff),
                danger_border: rgba8(180, 52, 47, 0.24),
                danger_wash: rgba8(180, 52, 47, 0.07),
                icon_bg: shade(0.045),
                kbd_bg: shade(0.045),
                track: shade(0.10),
                scrollbar_thumb: shade(0.20),
                r_xs: px(4.0),
                r_sm: px(6.0),
                r_md: px(8.0),
                r_lg: px(10.0),
                r_xl: px(12.0),
                radius: px(8.0),
                row_radius: px(8.0),
                pad_x: px(16.0),
                motion,
                font_mono: "ui-monospace, Cascadia Mono, Consolas, monospace",
            },
        }
    }
}

// Literal palette baselines recorded from the last verified design. The
// native theme tests do not need the retired WebView stylesheet.
#[cfg(test)]
mod palette_tests {
    use super::*;

    fn color(value: &str) -> Option<Rgba> {
        let value = value.trim();
        if let Some(hex) = value.strip_prefix('#')
            && hex.len() == 6
        {
            let channel = |range: std::ops::Range<usize>| {
                u8::from_str_radix(&hex[range], 16).ok().map(|v| v as f32 / 255.0)
            };
            return Some(Rgba {
                r: channel(0..2)?,
                g: channel(2..4)?,
                b: channel(4..6)?,
                a: 1.0,
            });
        }
        if let Some(inner) = value.strip_prefix("rgba(").and_then(|v| v.strip_suffix(')')) {
            let parts: Vec<f32> = inner.split(',').filter_map(|p| p.trim().parse().ok()).collect();
            if let [r, g, b, a] = parts[..] {
                return Some(Rgba {
                    r: r / 255.0,
                    g: g / 255.0,
                    b: b / 255.0,
                    a,
                });
            }
        }
        None
    }

    #[test]
    fn light_and_dark_palette_match_the_baseline() {
        for dark in [true, false] {
            let theme = Theme::for_mode(if dark { ThemeMode::Dark } else { ThemeMode::Light });
            for (token, actual, dark_value, light_value) in [
                ("--bg", theme.bg, "#121212", "#fafafa"),
                ("--bg-raised", theme.bg_raised, "#1b1b1b", "#ffffff"),
                ("--text", theme.text, "#c8c8c8", "#373737"),
                ("--text-dim", theme.text_dim, "#b0b0b0", "#525252"),
                ("--text-faint", theme.text_faint, "#888888", "#737373"),
                ("--text-select", theme.text_select, "rgba(255, 255, 255, 0.22)", "rgba(0, 0, 0, 0.14)"),
                ("--accent", theme.accent, "#ededed", "#171717"),
                ("--accent-fg", theme.accent_fg, "#121212", "#fafafa"),
                ("--border", theme.border, "rgba(255, 255, 255, 0.08)", "rgba(0, 0, 0, 0.08)"),
                ("--border-strong", theme.border_strong, "rgba(255, 255, 255, 0.13)", "rgba(0, 0, 0, 0.12)"),
                ("--divider", theme.divider, "rgba(255, 255, 255, 0.07)", "rgba(0, 0, 0, 0.065)"),
                ("--panel-edge", theme.panel_edge, "rgba(255, 255, 255, 0.1)", "rgba(0, 0, 0, 0.09)"),
                ("--panel-glint", theme.panel_glint, "rgba(255, 255, 255, 0.06)", "rgba(255, 255, 255, 0.25)"),
                ("--panel-highlight", theme.panel_highlight, "rgba(255, 255, 255, 0.1)", "rgba(255, 255, 255, 0.65)"),
                ("--panel-reflection", theme.panel_reflection, "rgba(255, 255, 255, 0.03)", "rgba(255, 255, 255, 0.03)"),
                ("--hover", theme.hover, "rgba(255, 255, 255, 0.045)", "rgba(0, 0, 0, 0.035)"),
                ("--hover-strong", theme.hover_strong, "rgba(255, 255, 255, 0.075)", "rgba(0, 0, 0, 0.055)"),
                ("--pressed", theme.pressed, "rgba(255, 255, 255, 0.12)", "rgba(0, 0, 0, 0.09)"),
                ("--sel", theme.sel, "rgba(255, 255, 255, 0.085)", "rgba(0, 0, 0, 0.06)"),
                ("--sel-border", theme.sel_border, "rgba(255, 255, 255, 0.035)", "rgba(0, 0, 0, 0.04)"),
                ("--focus", theme.focus, "rgba(255, 255, 255, 0.38)", "rgba(0, 0, 0, 0.32)"),
                ("--danger", theme.danger, "#e06a6a", "#b4342f"),
                ("--danger-border", theme.danger_border, "rgba(224, 106, 106, 0.30)", "rgba(180, 52, 47, 0.24)"),
                ("--danger-wash", theme.danger_wash, "rgba(224, 106, 106, 0.09)", "rgba(180, 52, 47, 0.07)"),
                ("--icon-bg", theme.icon_bg, "rgba(255, 255, 255, 0.06)", "rgba(0, 0, 0, 0.045)"),
                ("--kbd-bg", theme.kbd_bg, "rgba(255, 255, 255, 0.06)", "rgba(0, 0, 0, 0.045)"),
                ("--track", theme.track, "rgba(255, 255, 255, 0.12)", "rgba(0, 0, 0, 0.1)"),
                ("--scrollbar-thumb", theme.scrollbar_thumb, "rgba(255, 255, 255, 0.2)", "rgba(0, 0, 0, 0.2)"),
            ] {
                let expected = color(if dark { dark_value } else { light_value })
                    .expect("valid native palette fixture");
                let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
                assert!(
                    close(expected.r, actual.r)
                        && close(expected.g, actual.g)
                        && close(expected.b, actual.b)
                        && close(expected.a, actual.a),
                    "{token}: expected {expected:?}, got {actual:?} (dark = {dark})",
                );
            }
        }
    }
}
