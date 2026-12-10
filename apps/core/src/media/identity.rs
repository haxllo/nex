/// Identity for a session whose source app id cannot be read.
///
/// The title is the only distinguishing signal left, so two id-less players
/// stay apart as long as they play different tracks. Two of them playing the
/// same track are genuinely indistinguishable and collapse — which is now
/// said out loud by the caller rather than silently.
pub(super) fn media_fallback_key(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        "media:unknown".to_string()
    } else {
        format!("media:{}", title.to_lowercase())
    }
}

#[cfg(any(feature = "gpui-panel", test))]
pub(super) fn owner_matches(expected: &str, id: &str, title: impl FnOnce() -> String) -> bool {
    !expected.is_empty()
        && if id.is_empty() {
            expected == media_fallback_key(&title())
        } else {
            expected == id
        }
}

/// SMTC only provides metadata, not a stable track id. Include the artist
/// and album: the same title can legitimately belong to different tracks.
#[cfg(any(feature = "gpui-panel", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackIdentity {
    title: String,
    artist: String,
    album: String,
}

#[cfg(any(feature = "gpui-panel", test))]
impl TrackIdentity {
    pub(crate) fn new(title: &str, artist: &str, album: &str) -> Self {
        Self {
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: album.to_owned(),
        }
    }
    pub(super) fn matches(&self, title: &str, artist: &str, album: &str) -> bool {
        self.title == title && self.artist == artist && self.album == album
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_queued_seek_cannot_cross_tracks_within_the_same_player() {
        let expected = TrackIdentity::new("Intro", "A", "Album");
        assert!(expected.matches("Intro", "A", "Album"));
        assert!(!expected.matches("Outro", "A", "Album"));
        assert!(!expected.matches("Intro", "B", "Album"));
        assert!(!expected.matches("Intro", "A", "A different album"));
    }

    #[test]
    fn native_transport_revalidates_source_and_uses_the_snapshot_identity_for_idless_apps() {
        assert!(owner_matches("B", "B", || panic!(
            "must not fetch metadata for named sources"
        )));
        assert!(!owner_matches("A", "B", String::new));
        assert!(!owner_matches("", "", String::new));
        assert!(owner_matches("media:élégie", "", || "Élégie".into()));
        assert!(!owner_matches("media:old", "", || "New".into()));
    }
}
