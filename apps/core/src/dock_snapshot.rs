//! Renderer-independent running-window snapshot. Only the host operates on HWNDs.
use serde::Serialize;
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockWindow {
    pub hwnd: isize,
    pub title: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockGroup {
    pub path: String,
    pub app: String,
    #[serde(serialize_with = "serialize_icon")]
    pub icon: Option<Arc<str>>,
    pub windows: Vec<DockWindow>,
}

fn serialize_icon<S: serde::Serializer>(
    icon: &Option<Arc<str>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    icon.as_deref().serialize(serializer)
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DockSnapshot {
    #[serde(rename = "dockGroups")]
    pub(crate) groups: Vec<DockGroup>,
}

impl DockSnapshot {
    /// Keep app slots stable while the shell's z-order changes. New arrivals
    /// append in their enumeration order; windows inside each group keep MRU order.
    /// The first snapshot, even if empty, is a real publication.
    pub(crate) fn changed(previous: Option<&Self>, mut groups: Vec<DockGroup>) -> Option<Self> {
        if let Some(previous) = previous {
            if previous.groups == groups {
                return None;
            }
            let order: HashMap<&str, usize> = previous
                .groups
                .iter()
                .enumerate()
                .map(|(index, group)| (group.path.as_str(), index))
                .collect();
            groups.sort_by_key(|group| {
                order
                    .get(group.path.as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
            if previous.groups == groups {
                return None;
            }
        }
        Some(Self { groups })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(name: &str, handles: &[isize], active: Option<isize>) -> DockGroup {
        DockGroup {
            path: format!("{name}.exe"),
            app: name.to_string(),
            icon: None,
            windows: handles
                .iter()
                .map(|h| DockWindow {
                    hwnd: *h,
                    title: format!("Title {h}"),
                    active: Some(*h) == active,
                })
                .collect(),
        }
    }

    #[test]
    fn publishes_initial_empty_and_skips_identical_scans() {
        let empty = DockSnapshot::changed(None, vec![]).unwrap();
        assert!(DockSnapshot::changed(Some(&empty), vec![]).is_none());
        let apps = vec![group("A", &[1, 2], Some(1)), group("B", &[3], None)];
        let snapshot = DockSnapshot::changed(Some(&empty), apps.clone()).unwrap();
        assert!(DockSnapshot::changed(Some(&snapshot), apps).is_none());
        assert!(
            DockSnapshot::changed(Some(&snapshot), vec![])
                .unwrap()
                .groups
                .is_empty()
        );
    }

    #[test]
    fn focus_changes_keep_slots_but_publish_mru_and_active_window() {
        let apps = vec![group("A", &[1, 2], Some(1)), group("B", &[3], None)];
        let snapshot = DockSnapshot::changed(None, apps).unwrap();
        let next = DockSnapshot::changed(
            Some(&snapshot),
            vec![group("B", &[3], Some(3)), group("A", &[2, 1], None)],
        )
        .unwrap();
        assert_eq!(next.groups[0].path, "A.exe");
        assert_eq!(next.groups[0].windows[0].hwnd, 2);
        assert!(next.groups[1].windows[0].active);
    }

    #[test]
    fn removed_apps_leave_and_new_apps_append_in_shell_order() {
        let snapshot =
            DockSnapshot::changed(None, vec![group("A", &[1], None), group("B", &[2], None)])
                .unwrap();
        let next = DockSnapshot::changed(
            Some(&snapshot),
            vec![
                group("D", &[4], None),
                group("B", &[2], None),
                group("C", &[3], None),
            ],
        )
        .unwrap();
        assert_eq!(
            next.groups
                .iter()
                .map(|g| g.app.as_str())
                .collect::<Vec<_>>(),
            ["B", "D", "C"]
        );
        // z-order alone must not trigger a redundant publication.
        assert!(
            DockSnapshot::changed(
                Some(&next),
                vec![
                    next.groups[2].clone(),
                    next.groups[1].clone(),
                    next.groups[0].clone()
                ]
            )
            .is_none()
        );
    }

    #[test]
    fn icon_and_title_updates_are_published() {
        let snapshot = DockSnapshot::changed(None, vec![group("A", &[1], None)]).unwrap();
        let mut apps = snapshot.groups.clone();
        apps[0].icon = Some(Arc::from("data:image/png;base64,fixture"));
        let painted = DockSnapshot::changed(Some(&snapshot), apps.clone()).unwrap();
        assert!(DockSnapshot::changed(Some(&painted), apps.clone()).is_none());
        apps[0].windows[0].title.push('!');
        assert!(DockSnapshot::changed(Some(&painted), apps).is_some());
    }

    #[test]
    fn webview_projection_preserves_existing_shape_including_warmed_icons() {
        let mut app = group("A", &[11], Some(11));
        app.icon = Some(Arc::from("data:image/png;base64,fixture"));
        let snapshot = DockSnapshot::changed(None, vec![app]).unwrap();
        assert_eq!(
            serde_json::to_value(snapshot).unwrap(),
            serde_json::json!({
                "dockGroups": [{"path":"A.exe","app":"A","icon":"data:image/png;base64,fixture",
                    "windows": [{"hwnd":11,"title":"Title 11","active":true}]}]
            })
        );
    }
}
