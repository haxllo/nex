use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct Reader {
    pub pending: Option<String>,
    pub session: Option<Session>,
    dismissed: Option<String>,
}

pub(super) struct Session {
    pub version: String,
    pub painted: Rc<Cell<bool>>,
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
        });
        true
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
