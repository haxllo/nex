//! Explorer owns the notification area. Keep its UIA objects on a bounded
//! MTA worker. Only display data and per-popup slots cross into GPUI.
use super::menu_model::{Choice, Panel, Row};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::HWND, System::Com::*, UI::Accessibility::*},
    core::Interface,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetShellWindow, GetWindowThreadProcessId,
};

mod artwork;
mod context;
mod discovery;
mod labels;
mod placement;
static BUSY: AtomicBool = AtomicBool::new(false);
const LIMIT: usize = 96;
struct Worker;
impl Drop for Worker {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

pub(super) struct Session {
    send: mpsc::SyncSender<(usize, Option<[i32; 2]>, Instant)>,
    receive: mpsc::Receiver<Panel>,
    deadline: Option<Instant>,
    pending: Option<Panel>,
}
pub(super) fn panel(message: &str) -> Panel {
    let mut rows = Vec::new();
    if !message.is_empty() {
        rows.push(Row::new(message, "", None));
    }
    if !message.is_empty()
        && message != "Reading system tray…"
        && crate::overlay::taskbar::primary_hidden()
        && crate::overlay::gpui_host::native_dock::active()
    {
        rows.push(Row {
            meta: Some("Turns off the Nex Dock".into()),
            ..Row::new("Restore Windows taskbar", "", Some(Choice::RestoreTaskbar))
        });
    }
    Panel {
        title: "System tray",
        badge: "",
        rows,
    }
}
impl Session {
    pub(super) fn start() -> Self {
        let (send, commands) = mpsc::sync_channel(1);
        let (publish, receive) = mpsc::channel();
        if !BUSY.swap(true, Ordering::AcqRel) {
            let guard = Worker;
            let _ = std::thread::Builder::new()
                .name("nex-tray-reader".into())
                .spawn(move || {
                    let _guard = guard;
                    unsafe {
                        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                            return;
                        }
                        if let Ok(ui) = CoCreateInstance::<_, IUIAutomation>(
                            &CUIAutomation,
                            None,
                            CLSCTX_INPROC_SERVER,
                        ) {
                            serve(ui, commands, publish);
                        }
                        CoUninitialize();
                    }
                });
        }
        Self {
            send,
            receive,
            deadline: Some(Instant::now() + Duration::from_secs(4)),
            pending: None,
        }
    }
    pub(super) fn act(&mut self, slot: usize, menu: Option<[i32; 2]>) {
        if self.deadline.is_some() {
            return;
        }
        if self.send.try_send((slot, menu, Instant::now())).is_err() {
            self.pending = Some(panel("Tray busy · try again"));
        } else {
            self.deadline = Some(Instant::now() + Duration::from_secs(4));
        }
    }
    pub(super) fn poll(&mut self) -> Option<&Panel> {
        match self.receive.try_recv() {
            Ok(view) => {
                self.pending = Some(view);
                self.deadline = None;
            }
            Err(reason)
                if self.deadline.is_some_and(|t| {
                    Instant::now() >= t || reason == mpsc::TryRecvError::Disconnected
                }) =>
            {
                self.deadline = None;
                self.pending = Some(panel("Explorer unavailable"));
            }
            _ => {}
        }
        self.pending.as_ref()
    }
    pub(super) fn published(&mut self) {
        self.pending = None;
    }
}

struct Item {
    element: IUIAutomationElement,
    name: String,
    hidden: bool,
    chevron: bool,
}
fn shell_pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    if !hwnd.0.is_null() {
        unsafe {
            GetWindowThreadProcessId(hwnd.0, &mut pid);
        }
    }
    pid
}

fn scan(ui: &IUIAutomation, diagnose: bool) -> Vec<Item> {
    let mut items = Vec::new();
    unsafe {
        let explorer = shell_pid(HWND(GetShellWindow()));
        if explorer == 0 {
            return items;
        }
        let find = |class| FindWindowW(class, std::ptr::null());
        let child =
            |parent, class| FindWindowExW(parent, std::ptr::null_mut(), class, std::ptr::null());
        let taskbar = find(windows_sys::w!("Shell_TrayWnd"));
        let overflow = find(windows_sys::w!("TopLevelWindowForOverflowXamlIsland"));
        let legacy = find(windows_sys::w!("NotifyIconOverflowWindow"));
        let bridge = windows_sys::w!("Windows.UI.Composition.DesktopWindowContentBridge");
        let toolbar = windows_sys::w!("ToolbarWindow32");
        let Ok(condition) = ui.CreateTrueCondition() else {
            return items;
        };
        // Query the content HWND directly. Explorer can omit the entire
        // XAML island from its parent UIA tree while the flyout is closed.
        let mut roots = Vec::new();
        for (parent, hidden) in [(overflow, true), (legacy, true), (taskbar, false)] {
            if shell_pid(HWND(parent)) != explorer {
                continue;
            }
            let mut content = child(parent, bridge);
            while !content.is_null() && roots.len() < 16 {
                roots.push((content, hidden, hidden));
                content = FindWindowExW(parent, content, bridge, std::ptr::null());
            }
            let area = if hidden {
                parent
            } else {
                child(parent, windows_sys::w!("TrayNotifyWnd"))
            };
            if !area.is_null() {
                let pager = child(area, windows_sys::w!("SysPager"));
                for container in [area, pager] {
                    if !container.is_null() {
                        let bar = child(container, toolbar);
                        if !bar.is_null() {
                            roots.push((bar, hidden, true));
                        }
                    }
                }
            }
            roots.push((parent, hidden, hidden));
        }
        let mut inspected = 0;
        let root_count = roots.len();
        for (raw, hidden, dedicated) in roots {
            if shell_pid(HWND(raw)) != explorer {
                continue;
            }
            let Ok(root) = ui.ElementFromHandle(HWND(raw)) else {
                continue;
            };
            let Ok(elements) = root.FindAll(TreeScope_Descendants, &condition) else {
                continue;
            };
            for i in 0..elements.Length().unwrap_or(0).min(512) {
                if items.len() >= LIMIT {
                    return items;
                }
                let Ok(element) = elements.GetElement(i) else {
                    continue;
                };
                inspected += 1;
                let class = element.CurrentClassName().unwrap_or_default().to_string();
                let id = if class.ends_with("NormalButton") {
                    element
                        .CurrentAutomationId()
                        .unwrap_or_default()
                        .to_string()
                } else {
                    String::new()
                };
                let button = dedicated
                    && (matches!(
                        element.CurrentControlType().ok(),
                        Some(UIA_ButtonControlTypeId | UIA_ListItemControlTypeId)
                    ) || element
                        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                        .is_ok());
                let Some(kind) = discovery::classify(&class, &id, dedicated, button) else {
                    continue;
                };
                if element.CurrentProcessId().ok() != Some(explorer as i32) {
                    continue;
                }
                let chevron = kind == discovery::Kind::Chevron;
                let mut name = element.CurrentName().unwrap_or_default().to_string();
                if name.trim().is_empty() {
                    name = element.CurrentHelpText().unwrap_or_default().to_string();
                }
                if name.trim().is_empty() && !chevron {
                    name = "Tray app".into();
                }
                let item = Item {
                    element,
                    name,
                    hidden,
                    chevron,
                };
                // A parent and its bridge may expose the same provider.
                // Two distinct apps can legitimately have identical labels.
                if !items.iter().any(|prior| same(ui, prior, &item)) {
                    items.push(item);
                }
            }
        }
        if diagnose {
            crate::logging::info(&format!(
                "[nex][tray] overflow={} roots={root_count} inspected={inspected} apps={} chevron={}",
                !overflow.is_null() || !legacy.is_null(),
                items.iter().filter(|i| !i.chevron).count(),
                items.iter().any(|i| i.chevron)
            ));
        }
    }
    items
}

fn invoke(item: &Item, anchor: Option<[i32; 2]>) -> bool {
    unsafe {
        if item.element.CurrentIsEnabled().is_ok_and(|v| !v.as_bool()) {
            return false;
        }
        if let Some(point) = anchor {
            if item.chevron {
                return false;
            }
            let Ok(provider) = item.element.cast::<IUIAutomationElement3>() else {
                return false;
            };
            let watcher = context::watch(point);
            let ok = provider.ShowContextMenu().is_ok();
            if !ok && let Some(stop) = watcher {
                let _ = stop.send(());
            }
            return ok;
        }
        if let Ok(pattern) = item
            .element
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        {
            return pattern.Invoke().is_ok();
        }
        item.element
            .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            )
            .and_then(|p| p.DoDefaultAction())
            .is_ok()
    }
}

fn project(items: &[Item], base: usize) -> Panel {
    let mut view = panel(if items.is_empty() {
        "Tray icons unavailable"
    } else {
        ""
    });
    let mut rows = Vec::new();
    let icons = artwork::load();
    for hidden in [false, true] {
        for (slot, item) in items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.hidden == hidden && !i.chevron)
        {
            let mut lines = item.name.lines().map(str::trim).filter(|s| !s.is_empty());
            let name = lines.next().unwrap_or_default();
            let mut row = Row::new(name, "", Some(Choice::Tray(base + slot, false)));
            row.meta = lines.next().map(str::to_owned);
            row.tray_icon = icons.resolve(&item.name);
            rows.push(row);
        }
    }
    if !items.iter().any(|i| i.hidden)
        && let Some(slot) = items.iter().position(|i| i.chevron)
    {
        rows.push(Row::new(
            "Open Windows tray",
            "",
            Some(Choice::Overflow(base + slot)),
        ));
    }
    view.rows.splice(0..0, rows);
    view
}

fn same(ui: &IUIAutomation, a: &Item, b: &Item) -> bool {
    a.name == b.name
        && a.hidden == b.hidden
        && a.chevron == b.chevron
        && unsafe { ui.CompareElements(&a.element, &b.element) }.is_ok_and(|v| v.as_bool())
}

fn serve(
    ui: IUIAutomation,
    commands: mpsc::Receiver<(usize, Option<[i32; 2]>, Instant)>,
    publish: mpsc::Sender<Panel>,
) {
    let mut items = scan(&ui, true);
    let mut base = 0;
    let mut view = project(&items, base);
    if publish.send(view.clone()).is_err() {
        return;
    }
    loop {
        let command = match commands.recv_timeout(Duration::from_secs(3)) {
            Ok(command) => Some(command),
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        let live = scan(&ui, false);
        let changed =
            items.len() != live.len() || items.iter().zip(&live).any(|(a, b)| !same(&ui, a, b));
        if !changed && command.is_none() {
            continue;
        }
        // Never transfer a stale slot to another item after a reorder or Explorer restart.
        let badge = if let Some((slot, context, at)) = command {
            let current = slot
                .checked_sub(base)
                .and_then(|index| items.get(index))
                .and_then(|original| live.iter().find(|item| same(&ui, original, item)));
            match current {
                None => "Tray changed",
                Some(_) if at.elapsed() > Duration::from_secs(3) => "Try again",
                Some(item) if invoke(item, context) => "",
                _ => "Unavailable",
            }
        } else {
            ""
        };
        if changed {
            base += LIMIT;
            items = live;
            view = project(&items, base);
        }
        view.badge = badge;
        if publish.send(view.clone()).is_err() {
            return;
        }
    }
}
