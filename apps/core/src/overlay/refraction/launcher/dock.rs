//! Resting native Dock only. Never place, grant or hide a window from
//! this module. A separate bridge means neither surface can accidentally
//! acknowledge or stop the other one's capture.
use super::{BLUR_PAD, Bridge, Crop, PanelBackground, Ticket, View, now_qpc, stop_slot, submit_slot};
use crate::overlay::{bar::native::acrylic, gpui_host::native_dock, refraction};
use std::sync::OnceLock;

fn allow_capture(permission: Option<&str>) -> bool {
    permission == Some("allow-monitor-capture")
}

pub(crate) fn opted_in() -> bool {
    static ALLOW: OnceLock<bool> = OnceLock::new();
    *ALLOW.get_or_init(|| {
        allow_capture(std::env::var("NEX_GPUI_DOCK_MATERIALS").ok().as_deref())
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Owner {
    raw: isize,
    epoch: u32,
    style: u64,
    picker: u64,
}

impl Owner {
    pub(crate) fn new(raw: isize, epoch: u32, style: u64) -> Self {
        Self { raw, epoch, style, picker: native_dock::picker_revision() }
    }

    pub(super) fn active(self) -> bool {
        self.picker == native_dock::picker_revision()
            && !native_dock::picker_open()
            && native_dock::owns_window(self.raw)
            && native_dock::owns(self.epoch)
            && native_dock::granted(self.epoch)
    }

    pub(super) fn measure(self) -> Option<View> {
        if !opted_in()
            || !self.active()
            || !native_dock::glass_owner(self.epoch, self.style)
        {
            return None;
        }
        let (monitor, bounds, client, dpi) = native_dock::glass_geometry(self.raw)?;
        Some(View {
            dock: Some(self),
            hwnd: self.raw,
            monitor,
            crop: Crop::measure(bounds, client, BLUR_PAD)?,
            dpi,
            background: PanelBackground::Glass,
        })
    }
}

/// The view receives only a revocable paint receipt, never a capture
/// object, a GPU resource, or access to a desktop frame.
pub(crate) struct Proof {
    ticket: Ticket,
    size: (u32, u32),
}

impl Proof {
    pub(crate) fn live(&self, width: i32, height: i32) -> bool {
        width > 0 && height > 0 && self.size == (width as u32, height as u32) && self.ticket.live()
    }
}

#[derive(Default)]
pub(crate) struct Surface {
    bridge: Option<Bridge>,
    excluded: Option<Owner>,
    denied: Option<Owner>,
}

impl Surface {
    fn release(&mut self) {
        stop_slot(&mut self.bridge);
        if let Some(owner) = self.excluded.take()
            && native_dock::owns_window(owner.raw)
        {
            refraction::set_capture_exclusion(owner.raw, false);
        }
    }

    pub(crate) fn stop(&mut self) {
        self.release();
        self.denied = None;
    }

    /// Retire a stale proof before the next foreground update. A policy
    /// change is a new admission decision even at identical geometry.
    pub(crate) fn prepare(&mut self, owner: Option<Owner>, dirty: bool) -> Option<Proof> {
        if dirty || owner.is_none() || (owner != self.excluded && owner != self.denied) {
            self.stop();
        }
        let owner = owner?;
        let request = self.bridge.as_ref()?.current.as_ref()?;
        if !request.ticket.current() {
            self.release();
            self.denied = Some(owner);
            return None;
        }
        if request.view.dock != Some(owner) || !request.view.owner_visible() {
            self.stop();
            return None;
        }
        Some(Proof {
            ticket: request.ticket.clone(),
            size: request.view.crop.panel,
        })
    }

    /// Called after final client placement outside a GPUI borrow. Capture
    /// can never be a precondition for the first frame or the Explorer lease.
    pub(crate) fn present(&mut self, owner: Owner) {
        if self.denied == Some(owner) {
            return;
        }
        if self.excluded != Some(owner) {
            self.stop();
            if owner.measure().is_none() {
                return;
            }
            // Debug screenshot mode vetoes capture *without* changing
            // the renderer back to the old Dock's desktop mirror.
            if std::env::var_os("NEX_GPUI_SPIKE_CAPTURE").is_some()
                || !refraction::enabled()
                || !acrylic::allows_transparency(owner.raw)
                || !refraction::set_capture_exclusion(owner.raw, true)
            {
                self.denied = Some(owner);
                crate::logging::warn("[gpui] dock material unavailable: policy or exclusion");
                return;
            }
            self.excluded = Some(owner);
        }
        // Exclusion can synchronously enter window code. Remeasure and
        // require a timestamp strictly later than placement and exclusion.
        let Some(view) = owner.measure() else {
            return self.stop();
        };
        let Some(after_qpc) = now_qpc() else {
            self.release();
            self.denied = Some(owner);
            return;
        };
        submit_slot(&mut self.bridge, view, after_qpc);
        if self.bridge.is_none() {
            self.release();
            self.denied = Some(owner);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod gpui_dock_glass_tests {
    use super::*;

    #[test]
    fn permission_is_exact() {
        for flag in [None, Some("1"), Some("true"), Some("allow-monitor-capture ")] {
            assert!(!allow_capture(flag));
        }
        assert!(allow_capture(Some("allow-monitor-capture")));
    }

    #[test]
    fn rest_proof_never_authorizes_picker_or_reopened_dock() {
        for scale in [100, 125, 150] {
            let (w, h) = (320 * scale / 100, 56 * scale / 100);
            let proof = Proof { ticket: Ticket::new(200), size: (w as u32, h as u32) };
            assert!(!proof.live(w, h));
            assert!(proof.ticket.acknowledge());
            assert!(proof.live(w, h));
            assert!(!proof.live(w + 1, h));
            assert!(!proof.live(w, h + 8));
            proof.ticket.retire();
            assert!(!proof.live(w, h));
            assert!(!proof.ticket.acknowledge());
        }
    }

    #[test]
    fn changing_style_epoch_picker_or_policy_retires_the_pending_strip() {
        // Exercise the actual queue with no worker, HWND or desktop capture.
        let a = Owner { raw: 0, epoch: 1, style: 2, picker: 3 };
        for (owner, dirty) in [
            (Some(Owner { epoch: 2, ..a }), false),
            (Some(Owner { style: 4, ..a }), false),
            (Some(Owner { picker: 5, ..a }), false),
            (Some(a), true),
            (None, false),
        ] {
            let (sender, rx) = crossbeam_channel::unbounded();
            let mut surface = Surface {
                bridge: Some(Bridge { sender, current: None }),
                excluded: Some(a),
                denied: None,
            };
            let view = View {
                dock: Some(a),
                hwnd: 0,
                monitor: 1,
                crop: Crop::measure((0, 0, 800, 600), (200, 538, 400, 56), 8).unwrap(),
                dpi: 96,
                background: PanelBackground::Glass,
            };
            submit_slot(&mut surface.bridge, view, 20);
            let pending = rx.try_recv().unwrap().unwrap();
            assert!(pending.ticket.current());
            assert!(surface.prepare(owner, dirty).is_none());
            assert!(!pending.ticket.acknowledge());
            assert!(rx.try_recv().unwrap().is_none());
            assert!(surface.excluded.is_none());
        }
    }

    #[test]
    fn measured_strip_stays_on_the_display_with_a_six_dip_bottom_gap() {
        for dpi in [96, 120, 144] {
            let px = |dip: i32| (dip * dpi + 48) / 96;
            let (w, h, gap) = (px(240), px(56), px(6));
            let x = -960 - w / 2;
            let y = 1080 - gap - h;
            let crop = Crop::measure((-1920, 0, 0, 1080), (x, y, w, h), BLUR_PAD).unwrap();
            assert_eq!(crop.panel, (w as u32, h as u32));
            assert_eq!(crop.top + crop.pad, y as u32);
            assert_eq!(crop.left + crop.pad, (x + 1920) as u32);
            assert!(crop.pad <= gap as u32);
        }
    }
}
