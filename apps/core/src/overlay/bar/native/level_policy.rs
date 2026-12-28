//! Sliders commit once on release; a repaint/rebind invalidates the gesture.
//! The number under the pointer is a preview, not confirmed hardware state.
pub(super) fn at(x: f32, left: f32, width: f32) -> Option<u8> {
    if !x.is_finite() || !left.is_finite() || !width.is_finite() || width <= 0. {
        return None;
    }
    Some(((x - left) / width).clamp(0., 1.).mul_add(100., 0.).round() as u8)
}
pub(super) fn adjust(value: u8, key: &str) -> Option<u8> {
    Some(match key {
        "left" => value.saturating_sub(1),
        "right" => value.saturating_add(1).min(100),
        "pageup" => value.saturating_add(10).min(100),
        "pagedown" => value.saturating_sub(10),
        _ => return None,
    })
}
#[cfg(test)]
mod gpui_device_slider_tests {
    use super::*;
    #[test]
    fn measures_actual_rail_and_saturates_both_endpoints() {
        assert_eq!(at(-100., 10., 172.), Some(0));
        assert_eq!(at(96., 10., 172.), Some(50));
        assert_eq!(at(500., 10., 172.), Some(100));
        assert_eq!(at(1., 1., 0.), None);
        assert_eq!(at(f32::NAN, 1., 2.), None);
        assert_eq!(adjust(98, "pageup"), Some(100));
        assert_eq!(adjust(2, "pagedown"), Some(0));
        assert_eq!(adjust(17, "right"), Some(18));
        assert_eq!(adjust(17, "enter"), None);
    }
}
