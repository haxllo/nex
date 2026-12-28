//! Material presentation for the shared Launcher HWND. A selection is not
//! proof that Acrylic or optics owns a committed layer for this exact frame.
//! Mirrors the Dock's faces: a live lens owns the whole sheet, capture-free
//! Acrylic owns a frosted clip, a waiting optical sheet paints the light
//! pending scrim, and anything else is solid.
use crate::{
    config::PanelBackground,
    overlay::{
        gpui_theme::{Theme, ThemeMode},
        glass_ps::InkTone,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Face {
    Solid,
    Frost,
    Lens,
}

impl Face {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Frost => "clipped-acrylic",
            Self::Lens => "optical-glass",
        }
    }
}

pub(super) fn acrylic_background(
    selected: PanelBackground,
    wants_optics: bool,
    optical_reserved: bool,
) -> PanelBackground {
    use PanelBackground::{Acrylic, Black, Glass};
    match (selected, wants_optics, optical_reserved) {
        // No compositor brush can bind while the optical queue/worker
        // still owns or can acquire its lower DirectComposition target.
        (Acrylic, _, true) => Black,
        (Glass, false, false) => Acrylic,
        _ => selected,
    }
}

/// The launcher's base material for this frame. A live Acrylic clip is
/// transparent over the compositor layer; an optical sheet that is selected
/// but not verified yet paints the light pending scrim (the verified Clear
/// glass has no tint of its own); anything else keeps the theme's solid fill.
pub(super) fn appearance(base: Theme, acrylic_live: bool, optical_pending: bool) -> Theme {
    if acrylic_live {
        let mut theme = base.desktop_acrylic();
        theme.border = Theme::acrylic_edge();
        theme
    } else if optical_pending {
        base.pending_glass()
    } else {
        base
    }
}

/// A verified optical frame owns the whole sheet and its ink.
pub(super) fn optical_appearance(base: Theme, live: Option<InkTone>) -> Theme {
    match live {
        Some(ink) => Theme::for_mode(ink.mode()).optical_glass(),
        None => base,
    }
}

pub(super) fn face(acrylic_live: bool, optical_live: bool) -> Face {
    if optical_live {
        Face::Lens
    } else if acrylic_live {
        Face::Frost
    } else {
        Face::Solid
    }
}

#[cfg(test)]
mod tests {
    use super::super::owned_geometry as geo;
    use super::*;
    use crate::overlay::gpui_acrylic::{Layout, Request, Sheet, Surface};

    #[test]
    fn gpui_launcher_material_glass_requires_no_capture_for_clipped_native_frost() {
        use PanelBackground::{Acrylic, Black, Glass, White};
        assert_eq!(acrylic_background(Glass, false, false), Acrylic);
        assert_eq!(acrylic_background(Glass, true, false), Glass);
        assert_eq!(acrylic_background(Glass, false, true), Glass);
        assert_eq!(acrylic_background(Acrylic, false, true), Black);
        assert_eq!(acrylic_background(Acrylic, false, false), Acrylic);
        for selected in [Black, White] {
            assert_eq!(acrylic_background(selected, false, false), selected);
        }
    }

    #[test]
    fn gpui_launcher_material_compact_results_all_apps_and_back_require_current_clips() {
        let work = geo::Rect {
            left: -1920,
            top: 36,
            width: 1920,
            height: 1044,
        };
        for dpi in [96, 120, 144] {
            let mut s = Surface::default();
            let mut previous = None;
            for desired in [
                geo::SEARCH,
                geo::list_height(),
                geo::app_library_height(),
                geo::SEARCH,
            ] {
                let c = geo::placement(work, dpi, desired).unwrap();
                let request = Request::new(
                    Some(7),
                    acrylic_background(PanelBackground::Glass, false, false),
                    ThemeMode::Dark,
                )
                .with_test_layout(Layout::sheets(
                    c.width,
                    c.height,
                    dpi,
                    Sheet {
                        x: 0,
                        y: 0,
                        w: c.width,
                        h: c.height,
                        radius_dip: 16,
    shape: crate::overlay::dock_shape::SheetShape::Rounded,
                    },
                    None,
                ));
                let receipt = s.begin(request).expect("a new physical clip");
                let solid = appearance(Theme::for_mode(ThemeMode::Dark), s.live(), false);
                assert_eq!(solid.panel_surface.a, 1.);
                assert_eq!(face(s.live(), false), Face::Solid);
                if let Some(old) = previous {
                    assert!(!s.finish(old, request, |_| panic!("stale geometry cannot reveal")));
                }
                assert!(s.finish(receipt, request, |_| true));
                let frosted = appearance(Theme::for_mode(ThemeMode::Dark), s.live(), false);
                assert_eq!(face(s.live(), false), Face::Frost);
                assert_eq!(frosted.panel_surface.a, 0.);
                previous = Some(receipt);
            }
        }
    }

    #[test]
    fn gpui_launcher_material_keeps_denied_policy_and_optical_handoff_light() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let base = Theme::for_mode(mode);
            let solid = appearance(base, false, false);
            assert_eq!(face(false, false), Face::Solid);
            assert_eq!(solid.panel_surface.a, 1.);

            let pending = appearance(base, false, true);
            assert_eq!(face(false, false), Face::Solid);
            // Nothing is painted until the first verified lens frame: no
            // scrim flash and no guessed foreground ink.
            assert_eq!(pending.panel_surface.a, 0.);
            assert_eq!(pending.border.a, 0.);
            assert_eq!(pending.text.a, 0.);
            assert_eq!(pending.text_dim.a, 0.);
            assert_eq!(pending.accent.a, 0.);

            let frosted = appearance(base, true, false);
            assert_eq!(face(true, false), Face::Frost);
            assert_eq!(frosted.panel_surface.a, 0.);
            assert_eq!(frosted.border, Theme::acrylic_edge());

            for ink in [InkTone::White, InkTone::Black] {
                let optical = optical_appearance(appearance(base, true, false), Some(ink));
                assert_eq!(face(true, true), Face::Lens);
                assert_eq!(optical.panel_surface.a, 0.);
                assert_eq!(optical.border.a, 0.);
                assert_eq!(optical.mode, ink.mode());
            }
            assert_eq!(optical_appearance(base, None).panel_surface, base.panel_surface);
        }
    }
}
