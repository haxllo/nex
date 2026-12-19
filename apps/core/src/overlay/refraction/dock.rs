//! Opt-in Dock optics. One nonactivating HWND; two independent rounded
//! sheets (strip and picker) in one transparent lower DirectComposition
//! frame, sized to the Dock's own layout. The shared live Glass
//! engine in `refraction::live` owns the capture, the worker and the receipt;
//! this module only supplies the Dock's geometry, consent and capture policy.
use super::{
    external::own_windows_excluded,
    launcher::source::Display,
    live::{Backdrop, Policy},
};
use crate::overlay::gpui_host::native_dock;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

pub(crate) use super::live::{Declined, Face, Glass, Plan, Sheet};
#[cfg(test)]
pub(crate) use super::live::placement_test_crops;

static DISPLAY_CONSENT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_display_consent(allowed: bool) {
    if DISPLAY_CONSENT.swap(allowed, Ordering::AcqRel) != allowed {
        native_dock::wake_if_open();
    }
}

pub(crate) fn explicitly_enabled() -> bool {
    DISPLAY_CONSENT.load(Ordering::Acquire)
}

impl Plan {
    pub(crate) fn dock_measure(
        hwnd: isize,
        epoch: u32,
        size: (u32, u32),
        dpi: u32,
        sheets: [Option<Sheet>; 2],
    ) -> Result<Self, Declined> {
        capture_policy(hwnd, epoch)?;
        let origin = super::live::physical_client(hwnd, size, dpi).ok_or(Declined::PLACEMENT)?;
        let display = Display::measure(hwnd).ok_or(Declined::new("Dock display unavailable"))?;
        let plan = super::live::Plan::measure(
            hwnd,
            epoch,
            size,
            dpi,
            sheets,
            origin,
            Backdrop::Display(display),
        )
        .ok_or(Declined::PLACEMENT)?;
        if !own_windows_excluded(&plan.areas.iter().flatten().copied().collect::<Vec<_>>(), Some(hwnd)) {
            return Err(Declined::new("a Nex window overlaps the Dock sample"));
        }
        Ok(plan)
    }
}

pub(crate) fn capture_policy(hwnd: isize, epoch: u32) -> Result<(), Declined> {
    if !explicitly_enabled() {
        return Err(Declined::CONSENT_OFF);
    }
    if !native_dock::glass_owner(hwnd, epoch) {
        return Err(Declined::PLACEMENT);
    }
    if !super::launcher::capture_excluded(hwnd) {
        return Err(Declined::new("Dock capture exclusion not confirmed"));
    }
    if !super::enabled() {
        return Err(Declined::new("refraction disabled"));
    }
    if let Some(reason) = crate::overlay::bar::native::acrylic_refusal(hwnd) {
        return Err(Declined::new(reason));
    }
    Ok(())
}

/// The Dock's live Glass: two sheets (strip, picker) over its display.
pub(crate) fn new_glass() -> Glass {
    Glass::new(Policy {
        valid: Arc::new(|plan: &Plan| capture_policy(plan.hwnd, plan.epoch).is_ok()),
        wake: Arc::new(native_dock::wake_if_open),
        role: "Dock",
        source: "display-backdrop",
        second: Some("picker"),
    })
}
