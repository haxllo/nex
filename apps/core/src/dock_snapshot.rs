//! Renderer-independent running-window snapshot. Only the host operates on HWNDs.
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DockTarget {
    pub hwnd: isize,
    pub pid: u32,
    pub thread: u32,
    /// First host publication in this continuous observation of the window.
    pub generation: u64,
}

impl DockTarget {
    fn owner(self) -> (isize, u32, u32) {
        (self.hwnd, self.pid, self.thread)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockAction {
    Activate,
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WindowState {
    pub minimized: bool,
    pub maximized: bool,
    pub can_maximize: bool,
    pub can_minimize: bool,
}

impl WindowState {
    pub(crate) fn allows(self, action: DockAction) -> bool {
        match action {
            DockAction::Minimize => self.can_minimize && !self.minimized,
            DockAction::Maximize => self.can_maximize && !self.maximized && !self.minimized,
            DockAction::Restore => self.minimized || self.maximized,
            DockAction::Activate | DockAction::Close => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockWindow {
    pub target: DockTarget,
    pub title: String,
    pub active: bool,
    #[serde(skip)]
    pub state: WindowState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockGroup {
    pub path: String,
    pub app: String,
    #[serde(serialize_with = "serialize_icon")]
    pub icon: Option<Arc<str>>,
    #[serde(skip)]
    pub(crate) artwork: Option<Arc<Vec<u8>>>,
    #[serde(skip)]
    pub(crate) artwork_light: Option<Arc<Vec<u8>>>,
    pub windows: Vec<DockWindow>,
}

impl DockGroup {
    pub(crate) fn menu_actions(
        &self,
        explicit: bool,
    ) -> impl Iterator<Item = (DockAction, &'static str)> + '_ {
        use DockAction::*;
        let single = self.windows.len() == 1;
        [
            (Restore, if single { "Restore" } else { "Restore all" }),
            (Minimize, if single { "Minimize" } else { "Minimize all" }),
            (Maximize, "Maximize"),
            (
                Close,
                if single {
                    "Close window"
                } else {
                    "Close all windows"
                },
            ),
        ]
        .into_iter()
        .filter(move |&(action, _)| {
            explicit
                && (single || action != Maximize)
                && self.windows.iter().any(|w| w.state.allows(action))
        })
    }
}

/// Native artwork belongs to the running group, not the launcher's shared
/// eviction clock. Only the most recent observed set is retained; hiding the
/// Dock does not enumerate an empty desktop or invalidate these assets.
#[cfg(feature = "gpui-panel")]
#[derive(Default)]
pub(crate) struct DockArtwork(HashMap<String, (Arc<Vec<u8>>, Option<Arc<Vec<u8>>>)>);

#[cfg(feature = "gpui-panel")]
impl DockArtwork {
    pub(crate) fn capture(
        &mut self,
        groups: &mut [DockGroup],
        mut shared: impl FnMut(&str) -> Option<(Arc<Vec<u8>>, Option<Arc<Vec<u8>>>)>,
    ) {
        let mut previous = std::mem::take(&mut self.0);
        for group in groups {
            let old = previous.remove(&group.path);
            let pair = shared(&group.path).or(old);
            match pair {
                Some((dark, light)) => {
                    self.0.insert(group.path.clone(), (dark.clone(), light.clone()));
                    group.artwork = Some(dark);
                    group.artwork_light = light;
                }
                None => {
                    group.artwork = None;
                    group.artwork_light = None;
                }
            }
        }
    }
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
    #[serde(skip)]
    generation: u64,
}

impl DockSnapshot {
    /// Keep app slots stable while the shell's z-order changes. New arrivals
    /// append in their enumeration order; windows inside each group keep MRU order.
    /// The first snapshot, even if empty, is a real publication.
    pub(crate) fn changed(previous: Option<&Self>, mut groups: Vec<DockGroup>) -> Option<Self> {
        // Never reuse a rendered target after its window disappeared from the
        // scan, even if Windows later hands the same HWND to the same thread.
        // JS transports the generation as an integer without precision loss.
        let generation = previous.map_or(1, |p| p.generation + 1);
        if generation > (1u64 << 53) - 1 {
            return previous.filter(|p| !p.groups.is_empty()).map(|p| Self {
                groups: Vec::new(),
                generation: p.generation,
            });
        }
        let known: HashMap<_, _> = previous
            .into_iter()
            .flat_map(|p| p.groups.iter())
            .flat_map(|g| {
                g.windows
                    .iter()
                    .map(move |w| ((g.path.as_str(), w.target.owner()), w.target.generation))
            })
            .collect();
        for group in &mut groups {
            for window in &mut group.windows {
                window.target.generation = known
                    .get(&(group.path.as_str(), window.target.owner()))
                    .copied()
                    .unwrap_or(generation);
            }
        }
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
        Some(Self { groups, generation })
    }

    pub(crate) fn matches_live(
        &self,
        target: DockTarget,
        live: impl FnOnce() -> Option<(DockTarget, String)>,
    ) -> bool {
        let Some(group) = self
            .groups
            .iter()
            .find(|group| group.windows.iter().any(|window| window.target == target))
        else {
            return false;
        };
        live()
            .is_some_and(|(current, path)| current.owner() == target.owner() && group.path == path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(hwnd: isize) -> DockTarget {
        DockTarget {
            hwnd,
            pid: 20,
            thread: 21,
            generation: 0,
        }
    }
    fn group(name: &str, handles: &[isize], active: Option<isize>) -> DockGroup {
        DockGroup {
            path: format!("{name}.exe"),
            app: name.to_string(),
            icon: None,
            artwork: None,
            artwork_light: None,
            windows: handles
                .iter()
                .map(|h| DockWindow {
                    target: target(*h),
                    title: format!("Title {h}"),
                    active: Some(*h) == active,
                    state: WindowState::default(),
                })
                .collect(),
        }
    }

    #[test]
    fn menu_tracks_window_capabilities_and_never_adds_actions_on_hover() {
        let mut app = group("Editor", &[1], None);
        let labels = |g: &DockGroup| {
            g.menu_actions(true)
                .map(|(_, label)| label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&app), ["Close window"]);
        app.windows[0].state = WindowState {
            can_minimize: true,
            can_maximize: true,
            ..Default::default()
        };
        assert_eq!(labels(&app), ["Minimize", "Maximize", "Close window"]);
        app.windows[0].state.maximized = true;
        assert_eq!(labels(&app), ["Restore", "Minimize", "Close window"]);
        app.windows[0].state.minimized = true;
        assert_eq!(labels(&app), ["Restore", "Close window"]);
        assert_eq!(app.menu_actions(false).count(), 0);
    }

    #[test]
    fn mixed_group_only_sends_commands_to_eligible_windows() {
        let mut app = group("Editor", &[1, 2], None);
        app.windows[0].state.minimized = true;
        app.windows[1].state.can_minimize = true;
        app.windows[1].state.can_maximize = true;
        let commands: Vec<_> = app
            .menu_actions(true)
            .map(|(action, label)| {
                let handles = app
                    .windows
                    .iter()
                    .filter(|w| w.state.allows(action))
                    .map(|w| w.target.hwnd)
                    .collect::<Vec<_>>();
                (label, handles)
            })
            .collect();
        assert_eq!(
            commands,
            [
                ("Restore all", vec![1]),
                ("Minimize all", vec![2]),
                ("Close all windows", vec![1, 2]),
            ]
        );
    }

    #[cfg(feature = "gpui-panel")]
    #[test]
    fn dock_art_survives_launcher_cache_eviction_but_not_app_departure() {
        let mut artwork = DockArtwork::default();
        let original = Arc::new(vec![1]);
        let new = Arc::new(vec![2]);
        let mut running = [group("A", &[1], None), group("B", &[2], None)];
        let original_light = Arc::new(vec![3]);
        let new_light = Arc::new(vec![4]);
        artwork.capture(&mut running, |path| {
            (path == "A.exe").then(|| (original.clone(), Some(original_light.clone())))
        });
        assert!(Arc::ptr_eq(running[0].artwork.as_ref().unwrap(), &original));
        assert!(Arc::ptr_eq(running[0].artwork_light.as_ref().unwrap(), &original_light));
        assert!(running[1].artwork.is_none());
        assert!(running[1].artwork_light.is_none());
        // Nothing is requested while the Dock is concealed. On reappearance
        // even a completely cleared shared cache cannot strip A's artwork.
        artwork.capture(&mut running, |_| None);
        assert!(Arc::ptr_eq(running[0].artwork.as_ref().unwrap(), &original));
        assert!(Arc::ptr_eq(running[0].artwork_light.as_ref().unwrap(), &original_light));
        artwork.capture(&mut running, |_| {
            Some((new.clone(), Some(new_light.clone())))
        });
        assert!(Arc::ptr_eq(running[0].artwork.as_ref().unwrap(), &new));
        assert!(Arc::ptr_eq(running[0].artwork_light.as_ref().unwrap(), &new_light));
        artwork.capture(&mut running[1..], |_| None);
        artwork.capture(&mut running, |_| None);
        assert!(running[0].artwork.is_none());
        assert!(running[0].artwork_light.is_none());
        assert!(Arc::ptr_eq(running[1].artwork.as_ref().unwrap(), &new));
        assert!(serde_json::to_value(&running[1]).unwrap().get("artwork").is_none());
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
        assert_eq!(
            next.groups[0].windows[0].target,
            snapshot.groups[0].windows[1].target
        );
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
    fn webview_projection_carries_the_same_display_target_and_warmed_icon() {
        let mut app = group("A", &[11], Some(11));
        app.icon = Some(Arc::from("data:image/png;base64,fixture"));
        let snapshot = DockSnapshot::changed(None, vec![app]).unwrap();
        let json = serde_json::to_value(&snapshot).unwrap();
        let row = &json["dockGroups"][0];
        assert_eq!(row["path"], "A.exe");
        assert_eq!(row["icon"], "data:image/png;base64,fixture");
        assert_eq!(row["windows"][0]["active"], true);
        assert_eq!(
            serde_json::from_value::<DockTarget>(row["windows"][0]["target"].clone()).unwrap(),
            snapshot.groups[0].windows[0].target
        );
        assert!(serde_json::from_str::<DockTarget>("11").is_err());
    }

    #[test]
    fn never_probes_a_target_missing_from_the_published_list() {
        let snapshot = DockSnapshot::changed(None, vec![group("A", &[1], None)]).unwrap();
        for stale in [
            target(2),
            DockTarget {
                pid: 77,
                ..target(1)
            },
            DockTarget {
                thread: 53,
                ..target(1)
            },
        ] {
            assert!(!snapshot.matches_live(stale, || panic!("not displayed")));
        }
    }

    #[test]
    fn same_owner_and_handle_after_disappearance_does_not_inherit_a_press() {
        let shown = DockSnapshot::changed(None, vec![group("A", &[1], None)]).unwrap();
        let prior = shown.groups[0].windows[0].target;
        let absent = DockSnapshot::changed(Some(&shown), vec![]).unwrap();
        let next = DockSnapshot::changed(Some(&absent), vec![group("A", &[1], None)]).unwrap();
        let replacement = next.groups[0].windows[0].target;
        assert_eq!(prior.owner(), replacement.owner());
        assert_ne!(prior.generation, replacement.generation);
        assert!(!next.matches_live(prior, || panic!("stale incarnation")));
        assert!(next.matches_live(replacement, || Some((target(1), "A.exe".into()))));
    }

    #[test]
    fn gone_reused_or_different_executable_targets_are_no_ops() {
        let snapshot = DockSnapshot::changed(None, vec![group("A", &[1], None)]).unwrap();
        let wanted = snapshot.groups[0].windows[0].target;
        for live in [
            None,
            Some((target(9), "A.exe".into())),
            Some((DockTarget { pid: 77, ..wanted }, "A.exe".into())),
            Some((
                DockTarget {
                    thread: 53,
                    ..wanted
                },
                "A.exe".into(),
            )),
            Some((wanted, "Different.exe".into())),
        ] {
            assert!(!snapshot.matches_live(wanted, || live));
        }
        assert!(snapshot.matches_live(wanted, || Some((wanted, "A.exe".into()))));
    }
}
