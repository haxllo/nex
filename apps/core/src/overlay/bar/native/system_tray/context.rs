//! UIA ShowContextMenu has no position parameter. Some apps use the
//! Explorer icon's position. Follow just the synchronous request's first
//! native popup, never a custom app window, existing menu or submenu.
use std::{
    ptr::{null, null_mut},
    sync::mpsc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::*,
    },
};

fn input() -> Option<u32> {
    let mut last = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as _,
        dwTime: 0,
    };
    (unsafe { GetLastInputInfo(&mut last) } != 0).then_some(last.dwTime)
}

fn menus() -> Vec<isize> {
    let mut result = Vec::new();
    let mut hwnd = null_mut();
    for _ in 0..64 {
        unsafe {
            hwnd = FindWindowExW(null_mut(), hwnd, windows_sys::w!("#32768"), null());
            if hwnd.is_null() {
                break;
            }
            if IsWindowVisible(hwnd) != 0 {
                result.push(hwnd as isize);
            }
        }
    }
    result
}

pub(super) fn watch(anchor: [i32; 2]) -> Option<mpsc::Sender<()>> {
    let start = Instant::now();
    let last = input()?;
    let existing = menus();
    let (stop, cancel) = mpsc::channel();
    std::thread::Builder::new()
        .name("nex-tray-menu".into())
        .spawn(move || {
            // Explorer can block in the provider until the menu closes. Bound
            // observation independently and abandon it on intervening input.
            while start.elapsed() < Duration::from_millis(450) {
                if cancel.try_recv().is_ok() || input() != Some(last) {
                    return;
                }
                unsafe {
                    let mut gui = GUITHREADINFO {
                        cbSize: std::mem::size_of::<GUITHREADINFO>() as _,
                        ..Default::default()
                    };
                    if GetGUIThreadInfo(0, &mut gui) != 0
                        && gui.flags & (GUI_POPUPMENUMODE | GUI_INMENUMODE) != 0
                        && !gui.hwndMenuOwner.is_null()
                    {
                        let thread = GetWindowThreadProcessId(gui.hwndMenuOwner, null_mut());
                        for id in menus() {
                            let hwnd = id as windows_sys::Win32::Foundation::HWND;
                            if thread == 0
                                || GetWindowThreadProcessId(hwnd, null_mut()) != thread
                                || existing.contains(&id)
                            {
                                continue;
                            }
                            let mut r = RECT::default();
                            if GetWindowRect(hwnd, &mut r) == 0
                                || r.right <= r.left
                                || r.bottom <= r.top
                            {
                                continue;
                            }
                            let [x, y] = anchor;
                            if (r.left - 12..=r.right + 12).contains(&x)
                                && (r.top - 12..=r.bottom + 12).contains(&y)
                            {
                                return;
                            }
                            let mut info = MONITORINFO {
                                cbSize: std::mem::size_of::<MONITORINFO>() as _,
                                ..Default::default()
                            };
                            let monitor =
                                MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
                            if GetMonitorInfoW(monitor, &mut info) == 0 {
                                return;
                            }
                            let work = info.rcWork;
                            if let Some([x, y]) = super::placement::position(
                                anchor,
                                [r.right - r.left, r.bottom - r.top],
                                [work.left, work.top, work.right, work.bottom],
                            ) && input() == Some(last)
                                && GetWindowThreadProcessId(hwnd, null_mut()) == thread
                            {
                                SetWindowPos(
                                    hwnd,
                                    null_mut(),
                                    x,
                                    y,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                                );
                            }
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        })
        .ok()?;
    Some(stop)
}
