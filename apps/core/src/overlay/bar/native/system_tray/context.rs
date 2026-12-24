//! ShowContextMenu doesn't accept coordinates. Arm before calling Explorer,
//! then follow a single native popup through its initial layout and DPI change.
//! No code runs inside the owner process. No pointer movement or focus changes.
use std::{
    cell::Cell,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
        },
        WindowsAndMessaging::*,
    },
};

static REQUEST: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    // OUTOFCONTEXT delivers events on the installing thread.
    static FIRST: Cell<Option<(HWND,u32)>> = const {Cell::new(None)};
}

fn native_menu(hwnd: HWND) -> bool {
    let mut name = [0u16; 16];
    let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    n == 6 && name[..6].iter().copied().eq("#32768".encode_utf16())
}

unsafe extern "system" fn popup(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    thread: u32,
    _: u32,
) {
    if !hwnd.is_null() && native_menu(hwnd) {
        FIRST.with(|first| {
            if first.get().is_none() {
                first.set(Some((hwnd, thread)))
            }
        });
    }
}

struct Hook(HWINEVENTHOOK);
impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            UnhookWinEvent(self.0);
        }
    }
}

fn interrupted() -> bool {
    // Moving the mouse or releasing Shift+F10 is part of normal invocation.
    [VK_ESCAPE, VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(key as i32) < 0 })
}

fn observe(
    anchor: [i32; 2],
    serial: usize,
    ready: mpsc::SyncSender<()>,
    cancel: mpsc::Receiver<()>,
) {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let [x, y] = anchor;
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        if GetMonitorInfoW(
            MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST),
            &mut info,
        ) == 0
        {
            return;
        }
        let work = info.rcWork;
        let mut msg = MSG::default();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        // Some providers only emit the visibility event. Latch the first
        // native popup across both signals so a submenu can't steal the anchor.
        let hooks = [EVENT_SYSTEM_MENUPOPUPSTART, EVENT_OBJECT_SHOW]
            .into_iter()
            .filter_map(|event| {
                let process = if cfg!(test) { std::process::id() } else { 0 };
                let hook = SetWinEventHook(
                    event,
                    event,
                    null_mut(),
                    Some(popup),
                    process,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                (!hook.is_null()).then(|| Hook(hook))
            })
            .collect::<Vec<_>>();
        if hooks.is_empty() {
            return;
        }
        if ready.send(()).is_err() {
            return;
        }
        let start = Instant::now();
        let mut settling = None;
        let mut moves = 0;
        while start.elapsed() < Duration::from_millis(900)
            && REQUEST.load(Ordering::Acquire) == serial
        {
            MsgWaitForMultipleObjectsEx(0, null(), 8, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return;
                }
                DispatchMessageW(&msg);
            }
            if interrupted() || cancel.try_recv().is_ok() {
                return;
            }
            let Some((hwnd, thread)) = FIRST.with(Cell::get) else {
                continue;
            };
            if thread == 0
                || GetWindowThreadProcessId(hwnd, null_mut()) != thread
                || !native_menu(hwnd)
            {
                return;
            }
            // The event can precede first paint and the active menu loop.
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as _,
                ..Default::default()
            };
            if GetGUIThreadInfo(thread, &mut gui) == 0
                || gui.flags & (GUI_POPUPMENUMODE | GUI_INMENUMODE) == 0
                || gui.hwndMenuOwner.is_null()
                || GetWindowThreadProcessId(gui.hwndMenuOwner, null_mut()) != thread
                || IsWindowVisible(hwnd) == 0
            {
                if settling.is_some() {
                    return;
                }
                continue;
            }
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r) == 0 || r.right <= r.left || r.bottom <= r.top {
                continue;
            }
            let since = settling.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(130) || moves >= 4 {
                return;
            }
            let Some([left, top]) = super::placement::position(
                anchor,
                [r.right - r.left, r.bottom - r.top],
                [work.left, work.top, work.right, work.bottom],
            ) else {
                return;
            };
            if [r.left, r.top] != [left, top] {
                if SetWindowPos(
                    hwnd,
                    null_mut(),
                    left,
                    top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                ) == 0
                {
                    return;
                }
                moves += 1;
            }
        }
    }
}

pub(super) fn watch(anchor: [i32; 2]) -> Option<mpsc::Sender<()>> {
    let serial = REQUEST.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let (ready, armed) = mpsc::sync_channel(0);
    let (stop, cancel) = mpsc::channel();
    std::thread::Builder::new()
        .name("nex-tray-menu".into())
        .spawn(move || observe(anchor, serial, ready, cancel))
        .ok()?;
    armed.recv_timeout(Duration::from_millis(80)).ok()?;
    Some(stop)
}

#[cfg(test)]
mod gpui_tray_popup_tests {
    use super::*;

    thread_local! {
        static CORNER: Cell<Option<[i32;2]>> = const {Cell::new(None)};
    }

    unsafe extern "system" fn inspect(owner: HWND, _: u32, id: usize, _: u32) {
        unsafe {
            KillTimer(owner, id);
            let thread = GetWindowThreadProcessId(owner, null_mut());
            let mut menu = null_mut();
            for _ in 0..64 {
                menu = FindWindowExW(null_mut(), menu, windows_sys::w!("#32768"), null());
                if menu.is_null() {
                    break;
                }
                if GetWindowThreadProcessId(menu, null_mut()) == thread
                    && IsWindowVisible(menu) != 0
                {
                    let mut r = RECT::default();
                    if GetWindowRect(menu, &mut r) != 0 {
                        CORNER.with(|value| value.set(Some([r.right, r.top])));
                    }
                    break;
                }
            }
            EndMenu();
        }
    }

    #[test]
    fn real_windows_menus_keep_the_same_tile_corner() {
        // Exercise user32 only on the isolated runner desktop. The test hook
        // is restricted to this process and the timer ends its own menu loop.
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        unsafe {
            let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let owner = CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!owner.is_null());
            let anchor = [540, 120];
            for title in [
                windows_sys::w!("Open"),
                windows_sys::w!("A wider application context menu"),
            ] {
                let menu = CreatePopupMenu();
                assert_ne!(AppendMenuW(menu, MF_STRING, 1, title), 0);
                CORNER.with(|value| value.set(None));
                let _watch = watch(anchor).expect("arm popup observer");
                assert_ne!(SetTimer(owner, 1, 500, Some(inspect)), 0);
                // Some modal loops suppress timer dispatch. Bound the test
                // even if that happens, and report the missing measurement.
                let (done, wait) = mpsc::channel::<()>();
                let handle = owner as isize;
                let watchdog = std::thread::spawn(move || {
                    if let Err(mpsc::RecvTimeoutError::Timeout) =
                        wait.recv_timeout(Duration::from_secs(3))
                    {
                        PostMessageW(handle as HWND, WM_CANCELMODE, 0, 0);
                    }
                });
                TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY,
                    45,
                    405,
                    0,
                    owner,
                    null(),
                );
                drop(done);
                watchdog.join().unwrap();
                KillTimer(owner, 1);
                DestroyMenu(menu);
                assert_eq!(CORNER.with(Cell::get), Some(anchor));
            }
            DestroyWindow(owner);
            SetThreadDpiAwarenessContext(old);
        }
    }
}
