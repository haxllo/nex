use std::{cell::Cell, rc::Rc};

pub(super) const FOOTER: f32 = 47.;
pub(super) const FRAME: f32 = 2.;
const SCROLL_MAX: f32 = 470.;
const OPEN_HEIGHT: f32 = SCROLL_MAX + FOOTER + FRAME;

#[derive(Default)]
pub(super) struct Reader {
    pub pending: Option<String>,
    pub session: Option<Session>,
    dismissed: Option<String>,
}

pub(super) struct Session {
    pub version: String,
    pub painted: Rc<Cell<bool>>,
    /// Per-opening: a late layout of the previous reader cannot size a new one.
    pub height: Rc<Cell<f32>>,
}

impl Reader {
    pub fn offer(&self) -> Option<&str> {
        self.pending
            .as_deref()
            .filter(|v| !v.is_empty() && Some(*v) != self.dismissed.as_deref())
    }

    pub fn open(&mut self) -> bool {
        if self.session.is_some() {
            return false;
        }
        let Some(version) = self.offer().map(str::to_string) else {
            return false;
        };
        self.session = Some(Session {
            version,
            painted: Default::default(),
            height: Rc::new(Cell::new(OPEN_HEIGHT)),
        });
        true
    }

    pub fn height(&self) -> Option<f64> {
        self.session.as_ref().map(|s| f64::from(s.height.get()))
    }

    pub fn measured_height(content: f32) -> f32 {
        if content.is_finite() && content > 0. {
            (content.ceil().min(SCROLL_MAX) + FOOTER + FRAME).min(OPEN_HEIGHT)
        } else {
            OPEN_HEIGHT
        }
    }

    pub fn close(&mut self) -> Option<String> {
        let session = self.session.take()?;
        if !session.painted.get() || Some(&session.version) != self.pending.as_ref() {
            return None;
        }
        self.dismissed = Some(session.version.clone());
        Some(session.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpui_reader_height_belongs_to_the_visible_session_not_the_search_row() {
        let mut r = Reader {
            pending: Some("1".into()),
            ..Reader::default()
        };
        assert_eq!(r.height(), None);
        assert!(r.open());
        assert_eq!(r.height(), Some(f64::from(OPEN_HEIGHT)));
        let old_height = r.session.as_ref().unwrap().height.clone();
        old_height.set(Reader::measured_height(200.25));
        assert_eq!(r.height(), Some(250.));
        assert_eq!(Reader::measured_height(1500.), OPEN_HEIGHT);
        r.close();
        assert_eq!(r.height(), None);
        assert!(r.open());
        old_height.set(70.);
        assert_eq!(r.height(), Some(f64::from(OPEN_HEIGHT)));
    }
    #[test]
    fn gpui_notes_hide_before_paint_keeps_the_offer() {
        let mut r = Reader::default();
        assert!(!r.open());
        r.pending = Some("1".into());
        assert!(r.open());
        let stale = r.session.as_ref().unwrap().painted.clone();
        assert_eq!(r.close(), None);
        assert!(r.open());
        stale.set(true);
        assert_eq!(r.close(), None);
        assert_eq!(r.offer(), Some("1"));
    }
    #[test]
    fn gpui_notes_only_acknowledge_the_version_actually_painted_once() {
        let mut r = Reader::default();
        r.pending = Some("1".into());
        assert!(r.open());
        r.session.as_ref().unwrap().painted.set(true);
        r.pending = Some("2".into());
        assert_eq!(r.close(), None);
        assert!(r.open());
        r.session.as_ref().unwrap().painted.set(true);
        assert_eq!(r.close().as_deref(), Some("2"));
        assert_eq!(r.close(), None);
        assert!(!r.open());
        r.pending = Some("3".into());
        assert!(r.open());
    }
}
