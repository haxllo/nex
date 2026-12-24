//! Explorer owns the notification area. Keep its UIA objects on a bounded
//! MTA worker. Only display data and per-popup slots cross into GPUI.
use super::{
    Hit,
    menu_model::{Choice, Panel, Row},
};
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
static BUSY: AtomicBool = AtomicBool::new(false);
const LIMIT: usize = 96;
struct Worker;
impl Drop for Worker {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

pub(super) struct Session {
    send: mpsc::SyncSender<(usize, bool, Instant)>,
    receive: mpsc::Receiver<Panel>,
    deadline: Option<Instant>,
    pending: Option<Panel>,
}
pub(super) fn panel(message: &str) -> Panel {
    let mut rows = Vec::new();
    if !message.is_empty() {
        rows.push(Row::new(message, "", None));
    }
    rows.push(Row {
        separator: true,
        ..Row::new("Taskbar settings", "", Some(Choice::Windows(Hit::Tray)))
    });
    if crate::overlay::taskbar::primary_hidden() && crate::overlay::gpui_host::native_dock::active()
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
    pub(super) fn act(&mut self, slot: usize, menu: bool) {
        if self.deadline.is_some() {
            return;
        }
        if self.send.try_send((slot, menu, Instant::now())).is_err() {
            self.pending = Some(panel("Tray unavailable · reopen to retry"));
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
                self.pending = Some(panel("Explorer unavailable · reopen to retry"));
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

fn scan(ui: &IUIAutomation) -> Vec<Item> {
    let mut items = Vec::new();
    unsafe {
        let explorer = shell_pid(HWND(GetShellWindow()));
        if explorer == 0 {
            return items;
        }
        let taskbar = FindWindowW(windows_sys::w!("Shell_TrayWnd"), std::ptr::null());
        if taskbar.is_null() {
            return items;
        }
        let area = FindWindowExW(
            taskbar,
            std::ptr::null_mut(),
            windows_sys::w!("TrayNotifyWnd"),
            std::ptr::null(),
        );
        let roots = [
            (taskbar, false),
            (
                FindWindowW(
                    windows_sys::w!("TopLevelWindowForOverflowXamlIsland"),
                    std::ptr::null(),
                ),
                true,
            ),
            (
                FindWindowW(
                    windows_sys::w!("NotifyIconOverflowWindow"),
                    std::ptr::null(),
                ),
                true,
            ),
        ];
        let Ok(condition) = ui.CreateTrueCondition() else {
            return items;
        };
        for (raw, hidden) in roots {
            let hwnd = HWND(raw);
            if shell_pid(hwnd) != explorer {
                continue;
            }
            let Ok(root) = ui.ElementFromHandle(hwnd) else {
                continue;
            };
            let Ok(elements) = root.FindAll(TreeScope_Descendants, &condition) else {
                continue;
            };
            for i in 0..elements.Length().unwrap_or(0).min(512) {
                if items.len() >= LIMIT {
                    break;
                }
                let Ok(element) = elements.GetElement(i) else {
                    continue;
                };
                if element.CurrentProcessId().ok() != Some(explorer as i32) {
                    continue;
                }
                let class = element.CurrentClassName().unwrap_or_default().to_string();
                let chevron = class == "SystemTray.ChevronIcon";
                let legacy = (hidden
                    || (!area.is_null()
                        && element.CurrentNativeWindowHandle().is_ok_and(|h| {
                            !h.0.is_null()
                                && windows_sys::Win32::UI::WindowsAndMessaging::IsChild(area, h.0)
                                    != 0
                        })))
                    && element.CurrentControlType().ok() == Some(UIA_ButtonControlTypeId)
                    && element
                        .CurrentFrameworkId()
                        .is_ok_and(|id| id.to_string() == "Win32")
                    && (class == "ToolbarWindow32" || class.is_empty());
                if !(chevron || class == "SystemTray.NotifyIconView" || legacy) {
                    continue;
                }
                let name = element.CurrentName().unwrap_or_default().to_string();
                if name.trim().is_empty() || !element.CurrentIsEnabled().is_ok_and(|b| b.as_bool())
                {
                    continue;
                }
                items.push(Item {
                    element,
                    name,
                    hidden,
                    chevron,
                });
            }
        }
    }
    items
}

fn invoke(item: &Item, context: bool) -> bool {
    unsafe {
        if context {
            return !item.chevron
                && item
                    .element
                    .cast::<IUIAutomationElement3>()
                    .and_then(|e| e.ShowContextMenu())
                    .is_ok();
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
        "No icons reported by Explorer"
    } else {
        ""
    });
    let mut rows = Vec::new();
    let icons = artwork::load();
    for hidden in [false, true] {
        let mut heading = false;
        for (slot, item) in items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.hidden == hidden && !i.chevron)
        {
            if !heading {
                rows.push(Row::heading(if hidden { "Hidden icons" } else { "Apps" }));
                heading = true;
            }
            let mut lines = item.name.lines().map(str::trim).filter(|s| !s.is_empty());
            let name = lines.next().unwrap_or_default();
            let mut row = Row::new(name, "", Some(Choice::Tray(base + slot, false)));
            row.meta = lines.next().map(str::to_owned);
            row.tray_icon = icons.get(&name.to_lowercase()).cloned();
            rows.push(row);
        }
    }
    if !items.iter().any(|i| i.hidden)
        && let Some(slot) = items.iter().position(|i| i.chevron)
    {
        rows.push(Row::new(
            "Show hidden icons",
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
    commands: mpsc::Receiver<(usize, bool, Instant)>,
    publish: mpsc::Sender<Panel>,
) {
    let mut items = scan(&ui);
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
        let live = scan(&ui);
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
