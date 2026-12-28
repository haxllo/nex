//! Explorer owns the icon view. Never hide or reparent it. If the shell
//! layout isn't recognizable, fail before showing any window.
use windows::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM},
    UI::WindowsAndMessaging::*,
};
use windows::core::{PCWSTR, w};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub struct Desktop {
    pub window: HWND,
    parent: HWND,
    below: Option<HWND>,
    pub bounds: RECT,
    probe: bool,
}

fn owner(window: HWND) -> u32 {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut id)) };
    id
}

fn layer(shell: HWND) -> Option<(HWND, Option<HWND>)> {
    let pid = owner(shell);
    if pid == 0 {
        return None;
    }
    unsafe {
        let icons = |h| FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), PCWSTR::null()).ok();
        let worker =
            |parent, after| FindWindowExW(parent, after, w!("WorkerW"), PCWSTR::null()).ok();
        // Raised desktop on Windows 11. Sit below the icons but above
        // the shell's own opaque wallpaper, not inside its paint target.
        if let Some(view) = icons(shell) {
            if owner(view) == pid
                && GetWindowLongPtrW(shell, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0
                && worker(Some(shell), Some(view)).is_some_and(|w| owner(w) == pid)
            {
                return Some((shell, Some(view)));
            }
        }
        // Older Explorer splits the icons and the background across two
        // top-level WorkerWs in the shell process.
        let mut last = None;
        for _ in 0..64 {
            let top = worker(None, last)?;
            if owner(top) == pid && icons(top).is_some() {
                let background = worker(None, Some(top))?;
                return (owner(background) == pid && icons(background).is_none())
                    .then_some((background, None));
            }
            last = Some(top);
        }
        None
    }
}

impl Desktop {
    pub fn create(probe: bool) -> Option<Self> {
        unsafe {
            let (parent, below) = if probe {
                // A hidden, owned root. No Explorer calls or visible output.
                (
                    CreateWindowExW(
                        Default::default(),
                        w!("STATIC"),
                        w!("Nex media probe"),
                        WS_POPUP,
                        0,
                        0,
                        640,
                        360,
                        None,
                        None,
                        None,
                        None,
                    )
                    .ok()?,
                    None,
                )
            } else {
                let shell = GetShellWindow();
                if shell.is_invalid() || owner(shell) == 0 {
                    return None;
                }
                layer(shell).or_else(|| {
                    // Request a separate wallpaper layer only when needed.
                    // Explorer doesn't provide a public live-wallpaper API.
                    for finish in [0, 1] {
                        let _ = SendMessageTimeoutW(
                            shell,
                            0x052c,
                            WPARAM(0xd),
                            LPARAM(finish),
                            SMTO_ABORTIFHUNG,
                            500,
                            None,
                        );
                    }
                    layer(shell)
                })?
            };
            let mut bounds = RECT::default();
            GetClientRect(parent, &mut bounds).ok()?;
            if bounds.right <= 0 || bounds.bottom <= 0 {
                return None;
            }
            let mut flags = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            if below.is_some() {
                flags |= WS_EX_LAYERED;
            }
            let window = CreateWindowExW(
                flags,
                w!("STATIC"),
                w!("Nex wallpaper"),
                WS_CHILD | WS_DISABLED | WS_CLIPCHILDREN,
                0,
                0,
                bounds.right,
                bounds.bottom,
                Some(parent),
                None,
                None,
                None,
            )
            .ok()?;
            let desktop = Self {
                window,
                parent,
                below,
                bounds,
                probe,
            };
            if below.is_some() {
                SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA).ok()?;
            }
            Some(desktop)
        }
    }

    pub fn show(&self) -> windows::core::Result<()> {
        unsafe {
            SetWindowPos(
                self.window,
                self.below,
                0,
                0,
                self.bounds.right,
                self.bounds.bottom,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }
    }

    pub fn valid(&self) -> bool {
        unsafe {
            let mut bounds = RECT::default();
            IsWindow(Some(self.window)).as_bool()
                && GetParent(self.window).ok() == Some(self.parent)
                && GetClientRect(self.parent, &mut bounds).is_ok()
                && bounds == self.bounds
                && self
                    .below
                    .is_none_or(|icons| GetParent(icons).ok() == Some(self.parent))
        }
    }

    pub fn pause(&self) -> bool {
        if self.probe {
            return false;
        }
        unsafe {
            let mut power = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut power) != 0 && power.SystemStatusFlag == 1 {
                return true;
            }
            let foreground = GetForegroundWindow();
            if foreground.is_invalid() {
                return true;
            }
            if owner(foreground) == owner(self.parent)
                && (foreground == GetShellWindow()
                    || FindWindowExW(
                        Some(foreground),
                        None,
                        w!("SHELLDLL_DefView"),
                        PCWSTR::null(),
                    )
                    .is_ok())
            {
                return false;
            }
            let mut app = RECT::default();
            let mut desktop = RECT::default();
            GetWindowRect(foreground, &mut app).is_ok()
                && GetWindowRect(self.parent, &mut desktop).is_ok()
                && app.left <= desktop.left
                && app.top <= desktop.top
                && app.right >= desktop.right
                && app.bottom >= desktop.bottom
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.window);
            if self.probe {
                let _ = DestroyWindow(self.parent);
            }
        }
    }
}
