//! Pick a presenter from the saved background and explicit preview flags. No
//! acrylic fallback is synthesized from semi-transparent GPUI paint.
use super::BarConfig;
use crate::{config::PanelBackground, overlay::model::Theme};
use std::sync::OnceLock;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripMaterial {
    Opaque,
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
}
fn flags() -> Flags {
    static FLAGS: OnceLock<Flags> = OnceLock::new();
    *FLAGS.get_or_init(|| Flags {
        opaque: std::env::var("NEX_GPUI_OPAQUE_BAR").as_deref() == Ok("1"),
        acrylic: std::env::var("NEX_GPUI_ACRYLIC_BAR").as_deref() == Ok("1"),
    })
}
pub(super) fn enabled() -> bool {
    let f = flags();
    f.opaque || f.acrylic
}
pub(super) fn mode(config: &BarConfig) -> Option<StripMaterial> {
    resolve(flags(), config.background, config.theme)
}
fn resolve(f: Flags, background: PanelBackground, theme: Theme) -> Option<StripMaterial> {
    match background {
        PanelBackground::Black | PanelBackground::White if f.opaque => Some(StripMaterial::Opaque),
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
    fn each_opt_in_selects_only_its_saved_material() {
        for opaque in [false, true] {
            for acrylic in [false, true] {
                for theme in [Theme::Dark, Theme::Light] {
                    let flags = Flags { opaque, acrylic };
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
                    assert_eq!(resolve(flags, PanelBackground::Glass, theme), None);
                }
            }
        }
    }
}
