//! Material presentation for the shared Launcher HWND. A selection is not
//! proof that Acrylic or optics owns a committed layer for this exact frame.
use crate::{
    config::PanelBackground,
    overlay::gpui_theme::{Theme, ThemeMode},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Face {
    Solid,
    Frost,
    Lens,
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

pub(super) fn presentation(
    base: ThemeMode,
    optics_live: Option<ThemeMode>,
    optics_cover: Option<ThemeMode>,
    acrylic_committed: bool,
) -> (Theme, Face) {
    if let Some(mode) = optics_live {
        (Theme::for_mode(mode).optical_glass(), Face::Lens)
    } else if let Some(mode) = optics_cover {
        (Theme::for_mode(mode), Face::Solid)
    } else if acrylic_committed {
        (Theme::for_mode(base).desktop_acrylic(), Face::Frost)
    } else {
        (Theme::for_mode(base), Face::Solid)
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
                    },
                    None,
                ));
                let receipt = s.begin(request).expect("a new physical clip");
                assert_eq!(
                    presentation(ThemeMode::Dark, None, None, s.live()).1,
                    Face::Solid
                );
                if let Some(old) = previous {
                    assert!(!s.finish(old, request, |_| panic!("stale geometry cannot reveal")));
                }
                assert!(s.finish(receipt, request, |_| true));
                let (theme, face) = presentation(ThemeMode::Dark, None, None, s.live());
                assert_eq!(face, Face::Frost);
                assert_eq!(theme.panel_surface.a, 0.);
                previous = Some(receipt);
            }
        }
    }

    #[test]
    fn gpui_launcher_material_keeps_denied_policy_and_optical_handoff_opaque() {
        let request = Request::new(Some(7), PanelBackground::Acrylic, ThemeMode::Light);
        let mut s = Surface::default();
        let receipt = s.begin(request).unwrap();
        assert!(s.finish(receipt, request, |_| false));
        let (theme, face) = presentation(ThemeMode::Light, None, None, s.live());
        assert_eq!(face, Face::Solid);
        assert_eq!(theme.panel_surface.a, 1.);

        let (cover, face) = presentation(ThemeMode::Light, None, Some(ThemeMode::Dark), true);
        assert_eq!(face, Face::Solid);
        assert_eq!(cover.mode, ThemeMode::Dark);
        assert_eq!(cover.panel_surface.a, 1.);
        let (optical, face) = presentation(ThemeMode::Light, Some(ThemeMode::Dark), None, false);
        assert_eq!(face, Face::Lens);
        assert_eq!(optical.panel_surface.a, 0.);
        assert_eq!(optical.border.a, 0.);
    }
}
