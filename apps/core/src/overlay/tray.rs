#![cfg(target_os = "windows")]

mod pump;
pub(crate) use pump::TrayPump;

use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, CREATESTRUCTW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetCursorPos, GetWindowLongPtrW, RegisterClassW,
    SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu, GWLP_USERDATA, HWND_MESSAGE, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_APP, WM_CREATE, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};

use crate::overlay::model::OverlayEvent;
use crate::overlay::shell_surface::recovery::{Access, Guard};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_F11,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, WM_HOTKEY};

const RESTORE_CHORD_ID: i32 = 0x4e58;
const RESTORE_MENU_ID: u32 = 41013;

const NEX_WM_TRAY_ICON: u32 = WM_APP + 18;
const TRAY_ICON_ID: u32 = 1;
const TRAY_MESSAGE_CLASS: &str = "NexTrayMessageWindow";

/// One row of the system menu, as data.
///
/// The tray's popup and the strip's menu are the same list read by two presenters:
/// a Win32 menu cannot be rendered in a DOM, so the rows are the unit they share
/// rather than the menu itself. Keeping them in one place is what stops the two
/// surfaces drifting into different item sets - which is exactly what would happen
/// if the strip carried its own copy of this list while the tray icon was retired.
pub(crate) struct MenuEntry {
    /// Stable name the page sends back. Not the code: the code is Win32's.
    pub id: &'static str,
    pub label: String,
    /// The `AppendMenuW` id. Kept in the same numeric range it always used, so
    /// `WM_COMMAND` values already in the wild still mean what they meant.
    pub code: u32,
    pub separator_before: bool,
    pub checked: bool,
    /// What choosing the row sends. One function per row, in the table, so there is
    /// no second `match` to forget an item in.
    pub event: fn() -> OverlayEvent,
    /// Whether the strip carries it. "Open Nex" does not: the strip is already
    /// there, and its search entry is that path.
    pub on_bar: bool,
}

fn ev_show() -> OverlayEvent {
    OverlayEvent::ExternalShow
}
fn ev_settings() -> OverlayEvent {
    OverlayEvent::OpenSettings
}
fn ev_updates() -> OverlayEvent {
    OverlayEvent::TrayCheckForUpdates
}
fn ev_game_mode() -> OverlayEvent {
    OverlayEvent::TrayToggleGameMode
}
fn ev_lock() -> OverlayEvent {
    OverlayEvent::TrayLock
}
fn ev_sleep() -> OverlayEvent {
    OverlayEvent::TraySleep
}
fn ev_shutdown() -> OverlayEvent {
    OverlayEvent::TrayShutdown
}
fn ev_restart() -> OverlayEvent {
    OverlayEvent::TrayRestart
}
fn ev_sign_out() -> OverlayEvent {
    OverlayEvent::TraySignOut
}
fn ev_quit() -> OverlayEvent {
    OverlayEvent::ExternalQuit
}

/// The system menu, in the order it is shown.
pub(crate) fn menu_entries(game_mode_enabled: bool) -> Vec<MenuEntry> {
    vec![
        MenuEntry {
            id: "open",
            label: "Open Nex".to_string(),
            code: 41001,
            separator_before: false,
            checked: false,
            event: ev_show,
            on_bar: false,
        },
        MenuEntry {
            id: "all-apps",
            label: "All apps".to_string(),
            code: 41012,
            separator_before: false,
            checked: false,
            event: || OverlayEvent::OpenAppLibrary,
            on_bar: true,
        },
        MenuEntry {
            id: "settings",
            label: "Nex settings".to_string(),
            code: 41011,
            separator_before: false,
            checked: false,
            event: ev_settings,
            on_bar: true,
        },
        MenuEntry {
            id: "updates",
            label: "Check for Updates".to_string(),
            code: 41003,
            separator_before: false,
            checked: false,
            event: ev_updates,
            on_bar: true,
        },
        MenuEntry {
            // Spell the state out rather than relying on a tick alone: a checkmark
            // is easy to miss, and game mode silently suppressing the hotkey is
            // exactly the kind of thing a user needs to see at a glance.
            id: "game-mode",
            label: if game_mode_enabled {
                "Game Mode: On".to_string()
            } else {
                "Game Mode: Off".to_string()
            },
            code: 41004,
            separator_before: true,
            checked: game_mode_enabled,
            event: ev_game_mode,
            on_bar: true,
        },
        MenuEntry {
            id: "lock",
            label: "Lock screen".to_string(),
            code: 41006,
            separator_before: true,
            checked: false,
            event: ev_lock,
            on_bar: true,
        },
        MenuEntry {
            id: "sleep",
            label: "Sleep PC".to_string(),
            code: 41007,
            separator_before: false,
            checked: false,
            event: ev_sleep,
            on_bar: true,
        },
        MenuEntry {
            // "PC" in the label, because bare "Shutdown"/"Restart" next to an app
            // icon read as "restart Nex" - and this one ends the Windows session.
            id: "shutdown",
            label: "Shut down PC".to_string(),
            code: 41008,
            separator_before: true,
            checked: false,
            event: ev_shutdown,
            on_bar: true,
        },
        MenuEntry {
            id: "restart",
            label: "Restart PC".to_string(),
            code: 41009,
            separator_before: false,
            checked: false,
            event: ev_restart,
            on_bar: true,
        },
        MenuEntry {
            id: "sign-out",
            label: "Sign out".to_string(),
            code: 41010,
            separator_before: false,
            checked: false,
            event: ev_sign_out,
            on_bar: true,
        },
        MenuEntry {
            id: "quit",
            label: "Quit".to_string(),
            code: 41005,
            separator_before: true,
            checked: false,
            event: ev_quit,
            on_bar: true,
        },
    ]
}
fn to_wide(s: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

fn copy_wide_text_into_buffer(buffer: &mut [u16], text: &str) {
    if buffer.is_empty() {
        return;
    }
    let wide = to_wide(text);
    let copy_len = wide
        .len()
        .saturating_sub(1)
        .min(buffer.len().saturating_sub(1));
    buffer[..copy_len].copy_from_slice(&wide[..copy_len]);
    buffer[copy_len] = 0;
}

fn tooltip_text(game_mode: bool, hotkey_issue: bool) -> String {
    if hotkey_issue {
        "Nex (hotkey issue)"
    } else if game_mode {
        "Nex (Game Mode)"
    } else {
        "Nex Launcher"
    }
    .to_string()
}

struct TrayState {
    event_tx: Sender<OverlayEvent>,
    config_path: String,
    game_mode_enabled: bool,
    hotkey_issue_active: bool,
    restore: Option<Guard>,
}

/// What the tray needs to exist, and the one place that decides whether it does.
///
/// The tray and the strip draw the same menu from `menu_entries`, so showing both is
/// showing the same list twice. The rule is: the tray is the fallback, on screen only
/// while the strip is switched off - a user who turns the bar off must still be able
/// to reach settings and quit. Held in one struct so the "create it" decision and the
/// "bring it back" decision cannot disagree about which surface is on.
pub(crate) struct TrayClient {
    pub event_tx: Sender<OverlayEvent>,
    pub config_path: String,
    pub game_mode_enabled: bool,
    /// Whether the tray should be on screen right now.
    pub visible: bool,
}

/// Whether the tray icon is needed: whenever the strip is not carrying its menu.
///
/// The strip counts only while it is available - enabled and answering. It stays
/// available while hidden for a fullscreen app, because it comes straight back;
/// a bar that is enabled but failed to start must not retire the one surface the
/// user can still reach.
pub(crate) fn tray_should_show(bar_enabled: bool, bar_available: bool) -> bool {
    !(bar_enabled && bar_available)
}

impl TrayClient {
    /// Create the icon if it should be visible, and remember the state either way.
    pub(crate) fn start(&self) -> Option<TrayIcon> {
        if !self.visible {
            crate::runtime::log_info("[nex] tray icon retired: the strip carries its menu");
            return None;
        }
        match TrayIcon::create(
            self.event_tx.clone(),
            self.config_path.as_str(),
            self.game_mode_enabled,
        ) {
            Ok(icon) => {
                crate::runtime::log_info("[nex] system tray icon created (no strip to carry its menu)");
                Some(icon)
            }
            Err(error) => {
                // A tray that cannot be created is worth knowing about, but it is not
                // worth ending the runtime over: the hotkey still works.
                crate::runtime::log_warn(&format!("[nex] tray icon unavailable: {error}"));
                None
            }
        }
    }

    /// Keep the state the menu would draw from, for a tray created later.
    pub(crate) fn remember_game_mode(&mut self, enabled: bool) {
        self.game_mode_enabled = enabled;
    }

    /// Bring the icon back or take it away, following the strip.
    pub(crate) fn set_visible(&mut self, tray: &mut Option<TrayIcon>, visible: bool) {
        if visible == self.visible {
            // Already in the right state. Said explicitly because a create/drop pair
            // per settings save would flash the notification area for nothing.
            if let Some(icon) = tray.as_ref() {
                icon.set_game_mode(self.game_mode_enabled);
            }
            return;
        }
        self.visible = visible;
        if !visible {
            // Dropped, not hidden: an icon left in the notification area is still a
            // second presenter of the same menu.
            *tray = None;
            crate::runtime::log_info("[nex] tray icon retired: the strip carries its menu");
            return;
        }
        *tray = self.start();
    }
}

pub(crate) struct TrayIcon {
    message_hwnd: HWND,
    icon_handle: isize,
    icon_added: bool,
    restore_registered: bool,
    state: Arc<Mutex<TrayState>>,
}

impl TrayIcon {
    pub(crate) fn create(
        event_tx: Sender<OverlayEvent>,
        config_path: &str,
        game_mode_enabled: bool,
    ) -> Result<Self, String> {
        let state = Arc::new(Mutex::new(TrayState {
            event_tx,
            config_path: config_path.to_string(),
            // Seed from the live config. Hardcoding `false` left the menu
            // unchecked for a session that started with game mode already on,
            // so the user had no way to tell the mode was active until they
            // toggled it twice.
            game_mode_enabled,
            hotkey_issue_active: false,
            restore: None,
        }));

        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class_name = to_wide(TRAY_MESSAGE_CLASS);

        let mut wnd_class: WNDCLASSW = unsafe { std::mem::zeroed() };
        wnd_class.lpfnWndProc = Some(tray_wnd_proc);
        wnd_class.hInstance = instance;
        wnd_class.lpszClassName = class_name.as_ptr();

        let atom = unsafe { RegisterClassW(&wnd_class) };
        if atom == 0 {
            let error = unsafe { GetLastError() };
            if error != 1410 {
                return Err(format!("RegisterClassW(tray message) failed: {error}"));
            }
        }

        let state_ptr = Arc::as_ptr(&state) as *mut std::ffi::c_void;

        let msg_hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                instance,
                state_ptr,
            )
        };
        if msg_hwnd.is_null() {
            return Err(format!(
                "CreateWindowExW(HWND_MESSAGE) failed: {}",
                unsafe { GetLastError() }
            ));
        }

        let icon_handle = Self::load_icon().inspect_err(|_| {
            // The HWND holds a borrowed pointer to state. Never leave that
            // pointer in a window after a failed creation.
            unsafe { DestroyWindow(msg_hwnd) };
        })?;

        // NIM_ADD — only succeeds after the message window exists
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = msg_hwnd;
        data.uID = TRAY_ICON_ID;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = NEX_WM_TRAY_ICON;
        data.hIcon = icon_handle as _;
        copy_wide_text_into_buffer(&mut data.szTip, &tooltip_text(false, false));

        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data as *const NOTIFYICONDATAW) };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            unsafe {
                DestroyWindow(msg_hwnd);
                DestroyIcon(icon_handle as _);
            }
            return Err(format!(
                "Shell_NotifyIconW(NIM_ADD) failed: {error}"
            ));
        }

        let icon = Self {
            message_hwnd: msg_hwnd,
            icon_handle,
            icon_added: true,
            restore_registered: false,
            state,
        };
        // Apply the tooltip once now that the icon exists. It was otherwise
        // only written on a state change, so a session that started with game
        // mode on showed the plain tooltip until something toggled.
        {
            let guard = icon.state.lock().unwrap_or_else(|e| e.into_inner());
            icon.update_tray_tooltip(&guard);
        }
        Ok(icon)
    }

    pub(crate) fn set_game_mode(&self, enabled: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.game_mode_enabled = enabled;
        self.update_tray_tooltip(&guard);
    }

    pub(crate) fn set_hotkey_issue(&self, active: bool) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.hotkey_issue_active = active;
        self.update_tray_tooltip(&guard);
    }

    fn load_icon() -> Result<isize, String> {
        let exe =
            std::env::current_exe().map_err(|error| format!("current_exe failed: {error}"))?;
        let wide: Vec<u16> = exe
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut small_icon = std::ptr::null_mut();
        let mut large_icon = std::ptr::null_mut();
        let extracted =
            unsafe { ExtractIconExW(wide.as_ptr(), 0, &mut large_icon, &mut small_icon, 1) };
        if !large_icon.is_null() {
            unsafe { DestroyIcon(large_icon) };
        }
        if extracted == 0 || small_icon.is_null() {
            return Err("ExtractIconExW did not return a small icon".to_string());
        }
        Ok(small_icon as isize)
    }

    fn update_tray_tooltip(&self, guard: &TrayState) {
        if !self.icon_added {
            return;
        }
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.message_hwnd;
        data.uID = TRAY_ICON_ID;
        data.uFlags = NIF_TIP;
        copy_wide_text_into_buffer(
            &mut data.szTip,
            &tooltip_text(guard.game_mode_enabled, guard.hotkey_issue_active),
        );
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data as *const NOTIFYICONDATAW);
        }
    }

    // Runs only on the HWND owner. Windows holds the hotkey until this
    // owner unregisters it or the window is destroyed. A mere icon handle
    // is not proof: verify the Explorer callback and the window each time.
    fn verify_restore(&mut self, on: bool, guard: &Guard) -> Access {
        if let Ok(mut state) = self.state.lock() {
            state.restore = on.then(|| guard.clone());
        } else {
            return Access::Lost;
        }
        if !on {
            self.unregister_restore();
            return Access::Lost;
        }
        if unsafe { IsWindow(self.message_hwnd) } == 0 {
            return Access::Lost;
        }
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.message_hwnd;
        data.uID = TRAY_ICON_ID;
        data.uFlags = NIF_MESSAGE;
        data.uCallbackMessage = NEX_WM_TRAY_ICON;
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } == 0 {
            return Access::Lost;
        }
        if !self.restore_registered {
            self.restore_registered = unsafe {
                RegisterHotKey(
                    self.message_hwnd, RESTORE_CHORD_ID,
                    MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, VK_F11 as u32,
                ) != 0
            };
        }
        if self.restore_registered { Access::Ready } else { Access::Conflict }
    }

    fn unregister_restore(&mut self) {
        if self.restore_registered {
            unsafe { UnregisterHotKey(self.message_hwnd, RESTORE_CHORD_ID) };
            self.restore_registered = false;
        }
    }

    fn remove_tray_icon(&mut self) {
        self.unregister_restore();
        if self.icon_added {
            self.icon_added = false;
            let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = self.message_hwnd;
            data.uID = TRAY_ICON_ID;
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &data as *const NOTIFYICONDATAW);
            }
        }
        if self.icon_handle != 0 {
            unsafe {
                DestroyIcon(self.icon_handle as _);
            }
            self.icon_handle = 0;
        }
        if !self.message_hwnd.is_null() {
            let hwnd = self.message_hwnd;
            self.message_hwnd = std::ptr::null_mut();
            unsafe {
                DestroyWindow(hwnd);
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove_tray_icon();
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let create_struct = lparam as *const CREATESTRUCTW;
        let state_ptr = unsafe { (*create_struct).lpCreateParams };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };
        return 0;
    }
    if msg == NEX_WM_TRAY_ICON || (msg == WM_HOTKEY && wparam == RESTORE_CHORD_ID as usize) {
        if hwnd.is_null() {
            return 0;
        }
        let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
        if state_ptr == 0 {
            return 0;
        }
        let state: &Mutex<TrayState> = unsafe { &*(state_ptr as *const Mutex<TrayState>) };

        if msg == WM_HOTKEY {
            if let Ok(state) = state.lock()
                && let Some(guard) = &state.restore
            {
                guard.revoke();
                let _ = state.event_tx.send(OverlayEvent::RestoreWindowsTaskbar);
            }
            return 0;
        }
        let lp = lparam as u32;
        if lp == WM_RBUTTONUP {
            // Snapshot what we need *before* TrackPopupMenu blocks,
            // so the mutex is not held across the modal menu loop.
            let snapshot = {
                let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                MenuSnapshot {
                    event_tx: guard.event_tx.clone(),
                    config_path: guard.config_path.clone(),
                    game_mode_enabled: guard.game_mode_enabled,
                    restore: guard.restore.clone(),
                }
            };
            show_context_menu(hwnd, &snapshot);
        } else if lp == WM_LBUTTONUP {
            let _ = state.lock().unwrap_or_else(|e| e.into_inner()).event_tx.send(OverlayEvent::ExternalShow);
        }
        return 0;
    }
    if msg == WM_DESTROY {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        return 0;
    }
    // SAFETY: hwnd is the tray window handle, fall through to default proc
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct MenuSnapshot {
    restore: Option<Guard>,
    event_tx: Sender<OverlayEvent>,
    config_path: String,
    game_mode_enabled: bool,
}

fn show_context_menu(hwnd: HWND, s: &MenuSnapshot) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    // The rows are the table, not a second list written out here: the strip draws
    // the same entries, and the labels - including the one that spells out game
    // mode's state - are decided once.
    let mut entries = menu_entries(s.game_mode_enabled);
    if s.restore.is_some() {
        entries.insert(1, MenuEntry {
            id: "restore-taskbar",
            label: format!("Restore Windows taskbar\t{}", super::shell_surface::recovery::SHORTCUT),
            code: RESTORE_MENU_ID,
            separator_before: false,
            checked: false,
            event: || OverlayEvent::RestoreWindowsTaskbar,
            on_bar: false,
        });
    }
    let labels: Vec<Vec<u16>> = entries.iter().map(|entry| to_wide(&entry.label)).collect();
    unsafe {
        for (entry, label) in entries.iter().zip(&labels) {
            if entry.separator_before {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            }
            let flags = MF_STRING
                | if entry.checked {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
            AppendMenuW(menu, flags, entry.code as usize, label.as_ptr());
        }
    }

    let mut cursor = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut cursor as *mut POINT);
        SetForegroundWindow(hwnd);
    }
    let selected = unsafe {
        TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            cursor.x,
            cursor.y,
            0,
            hwnd,
            std::ptr::null(),
        )
    } as u32;

    // Required by Win32: post a benign message so the menu's
    // internal message loop exits cleanly. Without this the
    // menu can appear frozen / uninteractive.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(hwnd, 0, 0, 0);
    }

    // One lookup, one send: the table says what a row means, so a row added there
    // cannot arrive in the menu and then do nothing.
    if let Some(entry) = entries.iter().find(|entry| entry.code == selected) {
        if selected == RESTORE_MENU_ID && let Some(guard) = &s.restore {
            guard.revoke();
        }
        let _ = s.event_tx.send((entry.event)());
    }
    unsafe {
        DestroyMenu(menu);
    }
}

/// What a row with this id sends, if there is one.
///
/// Ids are state-independent - only `game-mode`'s label and tick depend on the
/// config - so a lookup does not need the live snapshot, and a strip that answers a
/// click cannot read a stale menu.
pub(crate) fn menu_event(id: &str) -> Option<fn() -> OverlayEvent> {
    menu_entries(false)
        .into_iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.event)
}

#[cfg(test)]
mod tests {
    use super::{menu_entries, tooltip_text};

    #[test]
    fn restore_cannot_alias_a_shared_menu_command() {
        for game_mode in [false, true] {
            let mut codes = std::collections::HashSet::from([super::RESTORE_MENU_ID]);
            for row in menu_entries(game_mode) {
                assert!(codes.insert(row.code), "duplicate menu command: {}", row.id);
            }
        }
    }

    #[test]
    fn the_tray_stays_when_the_bar_is_not_really_there() {
        use super::tray_should_show;
        assert!(tray_should_show(false, false));
        // The lockout case: the setting says the bar carries the menu, but it is
        // not on screen, so the tray must stay.
        assert!(tray_should_show(true, false));
        assert!(!tray_should_show(true, true));
    }

    #[test]
    fn tooltip_reports_game_mode() {
        assert_eq!(tooltip_text(false, false), "Nex Launcher");
        assert_eq!(tooltip_text(true, false), "Nex (Game Mode)");
    }

    #[test]
    fn the_menu_row_carries_the_game_mode_state_as_content() {
        // The strip draws this row from the pushed state, not from the config, so a
        // row that did not change here would stay stale on the bar until a restart -
        // which is exactly what happened: the toggle worked and the row did not.
        let on = menu_entries(true);
        let off = menu_entries(false);
        let row = |entries: &[super::MenuEntry]| {
            entries
                .iter()
                .find(|entry| entry.id == "game-mode")
                .map(|entry| (entry.label.clone(), entry.checked))
                .unwrap()
        };
        assert_eq!(row(&on), ("Game Mode: On".to_string(), true));
        assert_eq!(row(&off), ("Game Mode: Off".to_string(), false));
        // Everything else is state-independent: ids are what the page sends back, and
        // a row whose id moved would dispatch to the wrong event.
        let ids: Vec<_> = off.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, on.iter().map(|entry| entry.id).collect::<Vec<_>>());
    }

    #[test]
    fn hotkey_issue_outranks_game_mode_in_the_tooltip() {
        // A hotkey that does not work is more urgent than the mode state, and
        // hiding it behind "(Game Mode)" would leave the user with no clue why
        // nothing happens.
        assert_eq!(tooltip_text(false, true), "Nex (hotkey issue)");
        assert_eq!(tooltip_text(true, true), "Nex (hotkey issue)");
    }
}
