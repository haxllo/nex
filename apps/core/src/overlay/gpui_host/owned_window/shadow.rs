//! Ask DWM for its stock frame shadow without adding an HWND or changing
//! any window style, mask, hit test, or placement. Until proved on Windows,
//! a successful API call is only acceptance of the request.
use std::sync::OnceLock;
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{
        DWMNCRP_ENABLED, DWMNCRP_USEWINDOWSTYLE, DWMWA_NCRENDERING_POLICY,
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    },
    UI::Controls::MARGINS,
};

pub(in crate::overlay::gpui_host) fn set(hwnd: HWND, enabled: bool) {
    static REQUESTED: OnceLock<bool> = OnceLock::new();
    if hwnd.is_null()
        || !*REQUESTED.get_or_init(|| {
            std::env::var("NEX_GPUI_DWM_SHADOW_PREVIEW").as_deref() == Ok("1")
        })
    {
        return;
    }
    configure(
        enabled,
        |top| {
            let margins = MARGINS {
                cyTopHeight: top,
                ..Default::default()
            };
            unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) >= 0 }
        },
        |policy| unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY as u32,
                (&raw const policy).cast(),
                size_of::<i32>() as u32,
            ) >= 0
        },
    );
}

fn configure(
    enabled: bool,
    mut extend: impl FnMut(i32) -> bool,
    mut render: impl FnMut(i32) -> bool,
) {
    if enabled && extend(1) && render(DWMNCRP_ENABLED) {
        return;
    }
    // Restore default metrics/policy on exit from the shadowable mode or
    // after a partial request. Shadow failure must not fail window reveal.
    extend(0);
    render(DWMNCRP_USEWINDOWSTYLE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_uses_only_a_one_pixel_frame() {
        let mut calls = Vec::new();
        let mut policy = Vec::new();
        configure(true, |px| { calls.push(px); true }, |value| { policy.push(value); true });
        assert_eq!(calls, [1]);
        assert_eq!(policy, [DWMNCRP_ENABLED]);
    }

    #[test]
    fn the_picker_and_partial_failures_restore_the_default_frame() {
        for enabled in [true, false] {
            let mut calls = Vec::new();
            let mut policy = Vec::new();
            configure(enabled, |px| { calls.push(px); true }, |value| {
                policy.push(value);
                value == DWMNCRP_USEWINDOWSTYLE
            });
            assert_eq!(calls, if enabled { vec![1, 0] } else { vec![0] });
            assert_eq!(
                policy,
                if enabled { vec![DWMNCRP_ENABLED, DWMNCRP_USEWINDOWSTYLE] }
                else { vec![DWMNCRP_USEWINDOWSTYLE] }
            );
        }
    }
}
