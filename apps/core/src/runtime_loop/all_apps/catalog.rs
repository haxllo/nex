use crate::model::SearchItem;
use std::collections::HashSet;

// One projection bounds the icon queue and WebView payload, not the library.
// Repeating the heading on the next page prevents orphaned grid sections.
const PAGE_SIZE: usize = 84;
const RECENT_LIMIT: usize = 8;

struct Entry {
    item: SearchItem,
    key: String,
    label: String,
    heading: String,
}

#[derive(Default)]
pub(super) struct Catalog(Vec<Entry>);

pub(super) struct Page<'a> {
    pub index: usize,
    pub pages: usize,
    pub total: usize,
    pub entries: Vec<(&'a str, &'a SearchItem)>,
}

fn key(path: &str) -> String {
    path.trim().replace('/', "\\").to_ascii_lowercase()
}

impl Catalog {
    pub fn new(items: Vec<SearchItem>) -> Self {
        let mut apps: Vec<_> = items
            .into_iter()
            .filter(|i| {
                i.kind.eq_ignore_ascii_case("app")
                    && !i.title.trim().is_empty()
                    && !i.path.trim().is_empty()
                    && !i.id.trim().is_empty()
            })
            .map(|item| Entry {
                key: key(&item.path),
                label: item.title.trim().to_lowercase(),
                heading: item
                    .title
                    .trim()
                    .chars()
                    .next()
                    .filter(|c| c.is_alphabetic())
                    .map(|c| c.to_uppercase().collect())
                    .unwrap_or_else(|| "#".into()),
                item,
            })
            .collect();
        // Keep the most recently used alias for a duplicate path. Never
        // collapse same-named installations with different launch targets.
        apps.sort_by(|a, b| {
            b.item
                .last_launched_at
                .cmp(&a.item.last_launched_at)
                .then_with(|| a.label.cmp(&b.label))
                .then_with(|| a.item.id.cmp(&b.item.id))
        });
        let mut seen = HashSet::new();
        apps.retain(|app| seen.insert(app.key.clone()));
        apps.sort_by(|a, b| {
            a.heading
                .cmp(&b.heading)
                .then_with(|| a.label.cmp(&b.label))
                .then_with(|| a.key.cmp(&b.key))
        });
        Self(apps)
    }

    pub fn page(&self, pins: &[String], query: &str, page: usize) -> Page<'_> {
        let query = query.to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        let matches = |entry: &&Entry| words.iter().all(|word| entry.label.contains(word));
        let mut seen = HashSet::new();
        let mut ordered = Vec::new();
        if words.is_empty() {
            for pin in pins {
                let path = key(pin);
                if let Some(app) = self.0.iter().find(|app| app.key == path)
                    && seen.insert(&app.key)
                {
                    ordered.push(("Pinned", &app.item));
                }
            }
            let mut recent: Vec<_> = self
                .0
                .iter()
                .filter(|e| e.item.last_launched_at > 0 && !seen.contains(&e.key))
                .collect();
            recent.sort_by_key(|e| std::cmp::Reverse(e.item.last_launched_at));
            for app in recent.into_iter().take(RECENT_LIMIT) {
                seen.insert(&app.key);
                ordered.push(("Recent", &app.item));
            }
        }
        for app in self.0.iter().filter(matches) {
            if !seen.contains(&app.key) {
                ordered.push((
                    if words.is_empty() {
                        app.heading.as_str()
                    } else {
                        "Matches"
                    },
                    &app.item,
                ));
            }
        }
        let total = ordered.len();
        let pages = total.div_ceil(PAGE_SIZE).max(1);
        let index = page.min(pages - 1);
        Page {
            index,
            pages,
            total,
            entries: ordered
                .into_iter()
                .skip(index * PAGE_SIZE)
                .take(PAGE_SIZE)
                .collect(),
        }
    }
}

pub(super) fn still_installed(items: &[SearchItem], selected: &SearchItem) -> bool {
    items
        .iter()
        .find(|item| item.id == selected.id)
        .is_some_and(|item| {
            item.kind.eq_ignore_ascii_case("app")
                && item.path == selected.path
                && item.title == selected.title
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(name: &str) -> SearchItem {
        SearchItem::new(name, "app", name, &format!("C:/Apps/{name}"))
    }

    #[test]
    fn pins_only_resolve_installed_apps_and_win_over_recent() {
        let mut alias = app("Alias");
        alias.path = r"c:\apps\editor".into();
        let catalog = Catalog::new(vec![
            alias,
            app("Beta"),
            app("Alpha"),
            app("Editor").with_launch_usage(4, 20),
            app("Zoom").with_launch_usage(1, 10),
            SearchItem::new("x", "file", "File", "file"),
            SearchItem::new("bad", "app", "Uninstalled", " "),
        ]);
        let page = catalog.page(
            &[
                "stale".into(),
                "C:/Apps/Editor".into(),
                "c:/apps/editor".into(),
            ],
            "",
            0,
        );
        assert_eq!(
            page.entries
                .iter()
                .map(|(section, item)| (*section, item.title.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Pinned", "Editor"),
                ("Recent", "Zoom"),
                ("A", "Alpha"),
                ("B", "Beta")
            ]
        );
    }

    #[test]
    fn numeric_and_unicode_headings_stay_grouped() {
        let catalog = Catalog::new(vec![
            app("7Zip"),
            app("Tools"),
            app("工具"),
            app("_TEST"),
            app("text"),
        ]);
        let page = catalog.page(&[], "", 0);
        assert_eq!(
            page.entries.iter().map(|row| row.0).collect::<Vec<_>>(),
            ["#", "#", "T", "T", "工"]
        );
    }

    #[test]
    fn recent_is_bounded_and_library_is_not() {
        let catalog = Catalog::new(
            (0..201)
                .map(|i| app(&format!("App {i}")).with_launch_usage(1, i))
                .collect(),
        );
        let first = catalog.page(&[], "", 0);
        assert_eq!(
            first.entries.iter().filter(|(s, _)| *s == "Recent").count(),
            RECENT_LIMIT
        );
        assert_eq!(first.entries[0].1.title, "App 200");
        assert_eq!(first.pages, 3);
        let mut ids = HashSet::new();
        for n in 0..first.pages {
            let p = catalog.page(&[], "", n);
            assert!(p.entries.len() <= PAGE_SIZE);
            for (_, item) in p.entries {
                assert!(ids.insert(&item.id));
            }
        }
        assert_eq!(ids.len(), 201);
        assert_eq!(catalog.page(&[], "200", usize::MAX).index, 0);
    }

    #[test]
    fn literal_filter_keeps_duplicates_by_name_not_path_and_cannot_be_a_command() {
        let catalog = Catalog::new(vec![
            app("Déjà Vu"),
            SearchItem::new("other", "app", "Déjà Vu", "Elsewhere"),
        ]);
        assert_eq!(catalog.page(&[], "VU dé", 0).total, 2);
        for q in ["@", ">power", "1+1", "files:"] {
            assert_eq!(catalog.page(&[], q, 0).total, 0);
        }
    }

    #[test]
    fn missing_or_retargeted_identity_is_not_a_launch_request() {
        let before = app("Mail");
        let mut after = before.clone();
        after.path = "Elsewhere".into();
        assert!(still_installed(std::slice::from_ref(&before), &before));
        assert!(!still_installed(&[], &before));
        assert!(!still_installed(&[after], &before));
    }
}
