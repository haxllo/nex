//! Optical input for explicitly opted-in desktop surfaces. Capture one external
//! top-level window, not a monitor with Nex "subtracted". Other windows are
//! separate compositor sources by construction, even for queued frames.
use super::{Gpu, launcher::source};
use windows::{
    Graphics::Capture::{GraphicsCaptureItem, GraphicsCaptureSession},
    Win32::{
        Foundation::{E_FAIL, E_NOTIMPL, HWND},
        System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop,
    },
    core::{Result, factory},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::*,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}
impl Rect {
    pub(super) fn size(self) -> Option<(u32, u32)> {
        let w = u32::try_from(self.r.checked_sub(self.l)?).ok()?;
        let h = u32::try_from(self.b.checked_sub(self.t)?).ok()?;
        (w != 0 && h != 0).then_some((w, h))
    }
    fn contains(self, r: Self) -> bool {
        r.size().is_some() && self.l <= r.l && self.t <= r.t && self.r >= r.r && self.b >= r.b
    }
    fn intersects(self, r: Self) -> bool {
        self.l < r.r && r.l < self.r && self.t < r.b && r.t < self.b
    }
}
fn attr<T: Default>(hwnd: isize, key: i32) -> Option<T> {
    let mut result = T::default();
    (unsafe {
        DwmGetWindowAttribute(
            hwnd as _,
            key as _,
            (&mut result as *mut T).cast(),
            std::mem::size_of::<T>() as u32,
        )
    } >= 0)
        .then_some(result)
}
fn bounds(hwnd: isize) -> Option<Rect> {
    let RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    } = attr(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS)?;
    Some(Rect { l, t, r, b })
}
fn same_source(hwnd: isize) -> Option<(u32, u32)> {
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    (tid != 0 && pid != 0 && pid != unsafe { GetCurrentProcessId() }).then_some((tid, pid))
}
// Only use the basename for deny checks, never log window titles or paths.
fn external_app(pid: u32) -> bool {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return false;
    }
    let name = path[..len as usize]
        .rsplit(|&x| x == 92 || x == 47)
        .next()
        .unwrap_or_default();
    !name.is_empty()
        && ![
            "nex.exe",
            "nexuiprocess.exe",
            "nexdaemon.exe",
            "nexindexer.exe",
            "explorer.exe",
            "applicationframehost.exe",
            "shellexperiencehost.exe",
            "startmenuexperiencehost.exe",
            "searchhost.exe",
            "dwm.exe",
        ]
        .iter()
        .any(|n| {
            name.len() == n.len()
                && name
                    .iter()
                    .zip(n.bytes())
                    .all(|(&c, b)| c < 128 && (c as u8).eq_ignore_ascii_case(&b))
        })
}
fn normal_window(hwnd: isize) -> bool {
    let raw = hwnd as _;
    unsafe {
        GetAncestor(raw, GA_ROOTOWNER) == raw
            && IsWindowVisible(raw) != 0
            && IsIconic(raw) == 0
            && GetShellWindow() != raw
            && GetDesktopWindow() != raw
            && (GetWindowLongW(raw, GWL_EXSTYLE) as u32
                & (WS_EX_TRANSPARENT
                    | WS_EX_LAYERED
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOREDIRECTIONBITMAP))
                == 0
            && (GetWindowLongW(raw, GWL_STYLE) as u32 & WS_CAPTION) == WS_CAPTION
            && attr::<u32>(hwnd, DWMWA_CLOAKED) == Some(0)
    }
}
// If any visible foreign window sits between the lens and the source (or we
// cannot certify the z-order), the single-window image is not the background.
fn uncovered(src: isize, own: isize, sheets: &[Rect]) -> bool {
    let mut window = unsafe { GetTopWindow(std::ptr::null_mut()) };
    for _ in 0..1024 {
        let id = window as isize;
        if id == src {
            return true;
        }
        if id == 0 {
            break;
        }
        if id != own && !crate::overlay::gpui_acrylic::is_ambient_shadow(own, id) && unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 } {
            match attr::<u32>(id, DWMWA_CLOAKED) {
                None => return false,
                Some(0) => {
                    let Some(rect) = bounds(id) else { return false };
                    if sheets.iter().any(|s| rect.intersects(*s)) {
                        return false;
                    }
                }
                _ => {}
            }
        }
        window = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    false
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct External {
    hwnd: isize,
    id: (u32, u32),
    pub bounds: Rect,
}
impl External {
    pub(super) fn measure(hwnd: isize, own: isize, sheets: &[Rect]) -> Option<Self> {
        let id = same_source(hwnd)?;
        if !external_app(id.1) {
            return None;
        }
        let s = Self {
            hwnd,
            id,
            bounds: bounds(hwnd)?,
        };
        s.is_current(own, sheets).then_some(s)
    }
    pub(super) fn size(self) -> (u32, u32) {
        self.bounds.size().expect("measured nonempty window")
    }
    pub(super) fn is_current(self, own: isize, sheets: &[Rect]) -> bool {
        own != 0
            && self.hwnd != own
            && same_source(self.hwnd) == Some(self.id)
            && normal_window(self.hwnd)
            && bounds(self.hwnd) == Some(self.bounds)
            && self.bounds.size().is_some()
            && !sheets.is_empty()
            && sheets.iter().all(|&s| self.bounds.contains(s))
            && uncovered(self.hwnd, own, sheets)
    }
}
pub(super) struct Capture(source::Capture);
impl std::ops::Deref for Capture {
    type Target = source::Capture;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Capture {
    pub(super) fn new(gpu: &Gpu, src: External, eligible: impl Fn() -> bool) -> Result<Self> {
        if !eligible() {
            return Err(E_FAIL.into());
        }
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(E_NOTIMPL.into());
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(src.hwnd as _))? };
        source::Capture::for_item(gpu, item, src.size(), true, eligible).map(Self)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adjacent_windows_and_partial_coverage_are_not_part_of_the_lens() {
        let a = Rect {
            l: -1200,
            t: 30,
            r: 0,
            b: 900,
        };
        for scale in [96, 120, 144] {
            let sheet = Rect {
                l: -1199,
                t: 30,
                r: -1199 + 300 * scale / 96,
                b: 30 + 250 * scale / 96,
            };
            assert!(a.contains(sheet));
            assert!(!a.contains(Rect { t: 29, ..sheet }));
            assert!(!a.intersects(Rect {
                b: 30,
                t: 0,
                ..sheet
            }));
            assert!(!a.contains(Rect {
                r: sheet.l,
                ..sheet
            }));
        }
    }
}
