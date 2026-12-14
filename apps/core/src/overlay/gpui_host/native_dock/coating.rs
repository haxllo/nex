//! Owner-thread material transition. DWM changes do not select a renderer,
//! grant a presentation, or acquire/renew an Explorer lease.
use super::{Frame, PanelBackground, ThemeMode, granted};
use crate::overlay::bar::native::acrylic::{Face, Material};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct Finish {
    pub acrylic: bool,
    pub cover: Option<Arc<AtomicBool>>,
}

pub(super) struct Surface {
    material: Material,
    face: Face,
    cover: Option<Arc<AtomicBool>>,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            material: Material::Solid,
            face: Face::Solid,
            cover: None,
        }
    }
}

impl Surface {
    pub(super) fn prepare(&mut self, raw: isize, frame: &Frame, dirty: bool) -> Finish {
        let acrylic = frame.background == Some(PanelBackground::Acrylic);
        let next = Material::requested(acrylic, frame.mode == Some(ThemeMode::Dark));
        self.transition(
            next,
            granted(frame.epoch),
            dirty && acrylic,
            |material| material.confirmed(raw),
            |old, desired| old.prepare(raw, desired, "dock"),
        )
    }

    fn transition(
        &mut self,
        next: Material,
        visible: bool,
        invalidated: bool,
        confirmed: impl FnOnce(Material) -> bool,
        prepare: impl FnOnce(Face, Material) -> Face,
    ) -> Finish {
        if self.material != next
            || invalidated
            || self.cover.is_some()
            || (self.face.show_backdrop() && !confirmed(next))
        {
            // When visible, wait for one solid frame. This also installs
            // the rounded window region before enabling DWM. A cloaked
            // reveal can apply immediately: it must prove a new paint.
            if visible {
                let covered = self.cover.get_or_insert_with(|| Arc::new(AtomicBool::new(false)));
                if !covered.load(Ordering::Acquire) {
                    return Finish { acrylic: false, cover: Some(covered.clone()) };
                }
            }
            self.cover = None;
            self.face = prepare(self.face, next);
            self.material = next;
        }
        Finish { acrylic: self.face.show_backdrop(), cover: None }
    }
}

#[cfg(test)]
mod gpui_dock_acrylic_tests {
    use super::*;

    #[test]
    fn cloak_can_prepare_immediately_but_live_switch_requires_painted_cover() {
        let mut s = Surface::default();
        let dark = Material::requested(true, true);
        let light = Material::requested(true, false);
        let face = s.transition(dark, false, false, |_| false, |_, _| Face::Acrylic);
        assert!(face.acrylic);
        let hold = s.transition(light, true, false, |_| true, |_, _| panic!("too early"));
        assert!(!hold.acrylic);
        let ticket = hold.cover.unwrap();
        let again = s.transition(Material::Solid, true, false, |_| false, |_, _| panic!());
        assert!(Arc::ptr_eq(&again.cover.unwrap(), &ticket));
        ticket.store(true, Ordering::Release);
        let finish = s.transition(Material::Solid, true, false, |_| false, |old, next| {
            assert_eq!(old, Face::Acrylic);
            assert_eq!(next, Material::Solid);
            Face::Solid
        });
        assert!(!finish.acrylic && finish.cover.is_none());
        let other = s.transition(dark, true, false, |_| true, |_, _| panic!());
        assert!(!other.cover.unwrap().load(Ordering::Acquire));
    }

    #[test]
    fn failure_is_solid_and_does_not_retry_on_every_heartbeat() {
        let mut s = Surface::default();
        let dark = Material::requested(true, true);
        let denied = s.transition(dark, false, false, |_| true, |_, _| Face::Solid);
        assert!(!denied.acrylic);
        let stable = s.transition(dark, true, false, |_| panic!(), |_, _| panic!());
        assert!(!stable.acrylic && stable.cover.is_none());
        let retry = s.transition(dark, true, true, |_| false, |_, _| panic!());
        assert!(retry.cover.is_some());
        // A fresh cloaked reveal does not depend on an old window callback.
        assert!(s.transition(dark, false, false, |_| true, |_, _| Face::Acrylic).acrylic);
        assert!(s.transition(dark, true, false, |_| true, |_, _| panic!()).acrylic);
        let lost = s.transition(dark, true, false, |_| false, |_, _| panic!());
        assert!(!lost.acrylic && lost.cover.is_some());
    }
}
