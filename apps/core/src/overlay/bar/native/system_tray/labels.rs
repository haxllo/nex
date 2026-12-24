// Explorer stores the first tooltip. Live names often append sync status,
// unread counts or a second line. Never use a bare substring as identity.
pub(super) fn key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
pub(super) fn stem(text: &str) -> &str {
    let mut end = text.len();
    for separator in [
        " - ", " – ", " — ", " (", " [", ": ", " • ", " · ", " | ", ", ",
    ] {
        if let Some(i) = text.find(separator) {
            end = end.min(i);
        }
    }
    text[..end].trim()
}
pub(super) fn score(live: &str, saved: &str, exe: &str) -> u8 {
    if live.is_empty() || live == "tray app" {
        return 0;
    }
    if live == saved {
        return 4;
    }
    let app = stem(live);
    if app.len() < 3 {
        return 0;
    }
    if app == stem(saved) {
        return 3;
    }
    if !exe.is_empty() && app.replace(' ', "") == exe.replace(' ', "") {
        return 2;
    }
    0
}

#[test]
fn statuses_and_spacing_do_not_hide_artwork() {
    assert_eq!(
        score(
            &key(" OneDrive  – Syncing "),
            &key("OneDrive - Personal"),
            ""
        ),
        3
    );
    assert_eq!(score("my app (2)", "", "myapp"), 2);
    assert_eq!(score("mail pro", "mail", "mail"), 0);
    assert_eq!(score("tray app", "tray app", ""), 0);
    assert_eq!(score("mail pro", "mail pro", ""), 4);
}
