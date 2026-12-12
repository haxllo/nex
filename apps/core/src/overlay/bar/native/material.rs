//! Pick a presenter from the saved background and explicit preview flags. No
//! acrylic fallback is synthesized from semi-transparent GPUI paint.
use super::BarConfig;
use crate::{config::PanelBackground, overlay::model::Theme};
use std::sync::OnceLock;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripMaterial {
    Opaque,
    LiquidGlass,
    SystemAcrylic { dark: bool },
}

impl StripMaterial {
    pub(super) fn transparent(self) -> bool {
        self != Self::Opaque
    }
}

#[derive(Clone, Copy, Debug)]
struct Flags {
    opaque: bool,
    acrylic: bool,
    lens: bool,
}
fn flags() -> Flags {
    static FLAGS: OnceLock<Flags> = OnceLock::new();
    *FLAGS.get_or_init(|| Flags {
        opaque: std::env::var("NEX_GPUI_OPAQUE_BAR").as_deref() == Ok("1"),
        lens: std::env::var("NEX_GPUI_LIQUID_GLASS_BAR").as_deref() == Ok("1"),
        acrylic: std::env::var("NEX_GPUI_ACRYLIC_BAR").as_deref() == Ok("1"),
    })
}
pub(super) fn enabled() -> bool {
    let f = flags();
    f.opaque || f.acrylic || f.lens
}
pub(super) fn mode(config: &BarConfig) -> Option<StripMaterial> {
    let mode = resolve(flags(), config.background, config.theme);
    if mode == Some(StripMaterial::LiquidGlass) && !crate::overlay::refraction::configured_enabled()
    {
        None
    } else {
        mode
    }
}
/// Material and renderer readiness are separate. A refused opt-in lens must
/// not route an otherwise healthy GPUI strip back to the prototype renderer.
pub(super) fn strip_mode(
    config: &BarConfig,
    lens_ready: bool,
    lens_failed: bool,
) -> Option<StripMaterial> {
    let requested = resolve(flags(), config.background, config.theme);
    let refraction = crate::overlay::refraction::configured_enabled();
    glass_presenter(
        requested,
        refraction && lens_ready,
        lens_failed || !refraction,
    )
}

fn glass_presenter(
    requested: Option<StripMaterial>,
    lens_ready: bool,
    lens_failed: bool,
) -> Option<StripMaterial> {
    match requested {
        Some(StripMaterial::LiquidGlass) if lens_ready => requested,
        Some(StripMaterial::LiquidGlass) if lens_failed => Some(StripMaterial::Opaque),
        Some(StripMaterial::LiquidGlass) => None, // allow an in-flight clean commit
        _ => requested,
    }
}

fn resolve(f: Flags, background: PanelBackground, theme: Theme) -> Option<StripMaterial> {
    match background {
        PanelBackground::Black | PanelBackground::White if f.opaque => Some(StripMaterial::Opaque),
        PanelBackground::Glass if f.lens => Some(StripMaterial::LiquidGlass),
        PanelBackground::Acrylic if f.acrylic => Some(StripMaterial::SystemAcrylic {
            dark: theme == Theme::Dark,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod gpui_bar_material_tests {
    use super::*;
    #[test]
    fn gpui_glass_failure_keeps_the_native_strip_solid() {
        use StripMaterial::*;
        assert_eq!(glass_presenter(Some(LiquidGlass), false, false), None);
        assert_eq!(
            glass_presenter(Some(LiquidGlass), false, true),
            Some(Opaque)
        );
        assert_eq!(
            glass_presenter(Some(LiquidGlass), true, true),
            Some(LiquidGlass)
        );
        for requested in [None, Some(Opaque), Some(SystemAcrylic { dark: false })] {
            assert_eq!(glass_presenter(requested, false, true), requested);
        }
    }
    #[test]
    fn each_opt_in_selects_only_its_saved_material() {
        for opaque in [false, true] {
            for acrylic in [false, true] {
                for lens in [false, true] {
                    for theme in [Theme::Dark, Theme::Light] {
                        let flags = Flags {
                            opaque,
                            acrylic,
                            lens,
                        };
                        for bg in [PanelBackground::Black, PanelBackground::White] {
                            assert_eq!(
                                resolve(flags, bg, theme),
                                opaque.then_some(StripMaterial::Opaque)
                            );
                        }
                        assert_eq!(
                            resolve(flags, PanelBackground::Acrylic, theme),
                            acrylic.then_some(StripMaterial::SystemAcrylic {
                                dark: theme == Theme::Dark
                            })
                        );
                        assert_eq!(
                            resolve(flags, PanelBackground::Glass, theme),
                            lens.then_some(StripMaterial::LiquidGlass)
                        );
                    }
                }
            }
        }
    }
}
