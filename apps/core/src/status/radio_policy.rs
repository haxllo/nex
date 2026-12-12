//! Keep the OS identifier only on the host. A radio request names the unique
//! device and old state the user actually saw, not a slot in a later enumeration.
pub(super) fn unique<T>(mut candidates: impl Iterator<Item = T>) -> Option<T> {
    let one = candidates.next()?;
    candidates.next().is_none().then_some(one)
}
pub(super) fn still_matches(
    displayed_id: &str,
    actual_id: &str,
    observed: Option<bool>,
    wanted: bool,
) -> bool {
    !displayed_id.is_empty() && displayed_id == actual_id && observed == Some(!wanted)
}
#[cfg(test)]
mod gpui_radio_policy_tests {
    use super::*;
    #[test]
    fn missing_ambiguous_swapped_stale_or_unavailable_radio_cannot_be_changed() {
        assert_eq!(unique([0; 0].into_iter()), None);
        assert_eq!(unique([3, 4].into_iter()), None);
        assert_eq!(unique([3].into_iter()), Some(3));
        assert!(still_matches("fixture-1", "fixture-1", Some(true), false));
        assert!(!still_matches("fixture-1", "fixture-2", Some(true), false));
        assert!(!still_matches("fixture-1", "fixture-1", Some(false), false));
        assert!(!still_matches("fixture-1", "fixture-1", None, false));
        assert!(!still_matches("", "", Some(true), false));
    }
}
