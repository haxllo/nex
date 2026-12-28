//! Windows owns the blur and its tint. Only a positive readback on the
//! current GPUI window permits a transparent frame. The native solid face
//! and all controls still work without DWM or with reduced transparency.
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(windows)]
mod desktop;

static SETTINGS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn revision() -> usize {
    SETTINGS.load(Ordering::Relaxed)
}

pub(super) fn invalidate() {
    SETTINGS.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Material {
    Solid,
    Glass { settings: usize },
    Acrylic { dark: bool, settings: usize },
}

impl Material {
    pub(super) fn requested(acrylic: bool, dark: bool) -> Self {
        if acrylic {
            Self::Acrylic {
                dark,
                settings: revision(),
            }
        } else {
            Self::Solid
        }
    }

    pub(super) fn saved(bg: crate::config::PanelBackground, dark: bool) -> Self {
        use crate::config::PanelBackground as B;
        if bg == B::Glass { Self::Glass { settings: revision() } }
        else { Self::requested(bg == B::Acrylic, dark) }
    }

    pub(super) fn popup_style(self, light: bool, fallback: bool) -> (crate::config::PanelBackground, crate::overlay::gpui_theme::ThemeMode) {
        let (mut bg, mode) = self.style(light);
        if matches!(self, Self::Glass { .. }) && fallback { bg = crate::config::PanelBackground::Acrylic; }
        (bg, mode)
    }

    pub(super) fn style(self, light: bool) -> (crate::config::PanelBackground, crate::overlay::gpui_theme::ThemeMode) {
        use crate::{config::PanelBackground, overlay::gpui_theme::ThemeMode};
        let background = if matches!(self, Self::Acrylic { .. }) {
            PanelBackground::Acrylic
        } else {
            PanelBackground::Black
        };
        (background, if light { ThemeMode::Light } else { ThemeMode::Dark })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Face {
    Solid,
    // While switching, present one fully opaque frame before changing DWM.
    Replacing(Material),
    Acrylic,
}

trait Backdrop {
    fn allowed(&self) -> bool;
    fn install(&self, dark: bool) -> bool;
    fn matches(&self, dark: bool) -> bool;
    fn clear(&self);
}

impl Face {
    pub(super) fn show_backdrop(self) -> bool {
        self == Self::Acrylic
    }

    fn resolve(self, material: Material, window: &impl Backdrop) -> Self {
        if let Material::Acrylic { dark, .. } = material
            && window.allowed()
        {
            if window.install(dark) && window.matches(dark) {
                return Self::Acrylic;
            }
            // A failed setup may already have extended the frame.
            window.clear();
            return Self::Solid;
        }
        if self != Self::Solid {
            window.clear();
        }
        Self::Solid
    }

    #[cfg(windows)]
    pub(super) fn prepare(self, hwnd: isize, material: Material, role: &str) -> Self {
        let face = self.resolve(material, &desktop::Window(hwnd));
        if !matches!(material, Material::Solid) {
            let status = if face.show_backdrop() {
                "DWM Desktop Acrylic accepted"
            } else {
                "Acrylic unavailable; solid native surface"
            };
            crate::logging::info(&format!("[nex][bar] {role}: {status}"));
        }
        face
    }
}

#[cfg(windows)]
pub(in crate::overlay) fn acrylic_allowed(hwnd: isize) -> bool {
    acrylic_refusal(hwnd).is_none()
}

#[cfg(windows)]
pub(in crate::overlay) fn acrylic_refusal(hwnd: isize) -> Option<&'static str> {
    desktop::Window(hwnd).refusal()
}

/// Other rectangular GPUI clients can use the same checked DWM path without
/// creating or enabling an AppBar. None removes a previous backdrop. Call
/// only with the client's own HWND and while its content is fully opaque.
#[cfg(windows)]
pub(in crate::overlay) fn set_desktop_acrylic(hwnd: isize, dark: Option<bool>) -> bool {
    let window = desktop::Window(hwnd);
    let Some(dark) = dark else {
        window.clear();
        return false;
    };
    // A display or policy change can invalidate a previously live backdrop.
    // Clear even on eligibility failure, not just on a rejected install.
    let material = Material::requested(true, dark);
    Face::Replacing(material).resolve(material, &window).show_backdrop()
}

#[cfg(test)]
mod gpui_acrylic_tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Fake {
        denied: bool,
        reject: bool,
        dark: Option<bool>,
        calls: Cell<usize>,
        resets: Cell<usize>,
    }

    impl Backdrop for Fake {
        fn allowed(&self) -> bool {
            !self.denied
        }
        fn install(&self, _: bool) -> bool {
            self.calls.set(self.calls.get() + 1);
            !self.reject
        }
        fn matches(&self, dark: bool) -> bool {
            self.dark == Some(dark)
        }
        fn clear(&self) {
            self.resets.set(self.resets.get() + 1);
        }
    }

    #[test]
    fn glass_never_enables_lens_or_acrylic_on_strip_and_only_frosts_fallback_popups() {
        use crate::config::PanelBackground as B;
        for light in [false,true] {
            let glass=Material::saved(B::Glass,!light);
            assert_ne!(glass.style(light).0,B::Acrylic);
            assert_ne!(glass.popup_style(light,false).0,B::Acrylic);
            assert_eq!(glass.popup_style(light,true).0,B::Acrylic);
            for bg in [B::Black,B::White,B::Acrylic] {
                let m=Material::saved(bg,!light);
                assert_eq!(m.style(light),m.popup_style(light,true));
                assert_eq!(m.style(light),m.popup_style(light,false));
            }
        }
    }
    #[test]
    fn every_window_needs_its_own_matching_readback() {
        for dark in [true, false] {
            let material = Material::requested(true, dark);
            for actual in [None, Some(true), Some(false)] {
                let w = Fake {
                    dark: actual,
                    ..Default::default()
                };
                let face = Face::Solid.resolve(material, &w);
                assert_eq!(face.show_backdrop(), actual == Some(dark));
                assert_eq!(w.resets.get(), usize::from(actual != Some(dark)));
            }
        }
    }

    #[test]
    fn reduced_transparency_and_partial_failure_leave_solid_pixels() {
        let material = Material::requested(true, true);
        for denied in [true, false] {
            let w = Fake {
                denied,
                reject: true,
                dark: Some(true),
                ..Default::default()
            };
            assert_eq!(Face::Solid.resolve(material, &w), Face::Solid);
            assert_eq!(w.calls.get(), usize::from(!denied));
            assert_eq!(w.resets.get(), usize::from(!denied));
        }
    }

    #[test]
    fn switching_out_or_losing_permission_restores_an_opaque_face_before_teardown() {
        let w = Fake {
            denied: true,
            ..Default::default()
        };
        assert_eq!(Face::Solid.resolve(Material::Solid, &w), Face::Solid);
        assert_eq!(w.resets.get(), 0);
        for material in [Material::Solid, Material::requested(true, true)] {
            let switch = Face::Replacing(material);
            assert!(!switch.show_backdrop());
            assert_eq!(switch.resolve(material, &w), Face::Solid);
        }
        assert_eq!(w.resets.get(), 2);
        assert_eq!(w.calls.get(), 0);
    }

    #[test]
    fn palette_equality_cannot_hide_a_change_in_material_or_system_policy() {
        let acrylic = Material::requested(true, false);
        let solid = Material::requested(false, false);
        assert_ne!(acrylic, solid);
        assert_ne!(acrylic, Material::requested(true, true));
        invalidate();
        assert_ne!(acrylic, Material::requested(true, false));
        assert_eq!(solid, Material::requested(false, false));
    }
}
