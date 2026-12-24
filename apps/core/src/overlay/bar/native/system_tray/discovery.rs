//! UIA class names vary with the Explorer build. A generic button only
//! identifies an app inside a dedicated notification overflow or toolbar.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Kind {
    App,
    Chevron,
}

pub(super) fn classify(class: &str, id: &str, dedicated: bool, button: bool) -> Option<Kind> {
    let short = class.strip_prefix("SystemTray.").unwrap_or(class);
    if matches!(short, "ChevronIcon" | "ChevronIconView")
        || (!dedicated && short == "NormalButton" && id == "SystemTrayIcon")
    {
        Some(Kind::Chevron)
    } else if short == "NotifyIconView"
        || (short == "NormalButton" && matches!(id, "NotifyItemIcon" | "NotifyIconView"))
        || (dedicated && button)
    {
        Some(Kind::App)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overflow_buttons_are_apps_even_with_generic_classes() {
        for class in ["SystemTray.NormalButton", "ToolbarWindow32", "", "Button"] {
            assert_eq!(classify(class, "", true, true), Some(Kind::App));
            assert_eq!(classify(class, "", false, true), None);
        }
        assert_eq!(classify("TextBlock", "", true, false), None);
        assert_eq!(
            classify("SystemTray.NotifyIconView", "", false, false),
            Some(Kind::App)
        );
    }
    #[test]
    fn taskbar_chevron_is_distinct_from_apps_and_unrelated_buttons() {
        for (class, id) in [
            ("SystemTray.ChevronIconView", ""),
            ("SystemTray.ChevronIcon", ""),
            ("SystemTray.NormalButton", "SystemTrayIcon"),
        ] {
            assert_eq!(classify(class, id, false, true), Some(Kind::Chevron));
        }
        assert_eq!(
            classify("SystemTray.NormalButton", "QuickSettings", false, true),
            None
        );
        assert_eq!(
            classify("SystemTray.NormalButton", "SystemTrayIcon", true, true),
            Some(Kind::App)
        );
    }
}
