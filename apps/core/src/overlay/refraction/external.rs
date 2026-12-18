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
fn normal_window(hwnd: isize) -> std::result::Result<(), &'static str> {
    let raw = hwnd as _;
    unsafe {
        if GetAncestor(raw, GA_ROOTOWNER) != raw {
            return Err("source window is not a root-owned app window");
        }
        if IsWindowVisible(raw) == 0 || IsIconic(raw) != 0 {
            return Err("source window is hidden or minimized");
        }
        if GetShellWindow() == raw || GetDesktopWindow() == raw {
            return Err("source window belongs to the desktop shell");
        }
        let ex = GetWindowLongW(raw, GWL_EXSTYLE) as u32;
        if ex & (WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP) != 0 {
            return Err("source window is layered, transparent, a tool window, or has no redirection surface");
        }
        if (GetWindowLongW(raw, GWL_STYLE) as u32 & WS_CAPTION) != WS_CAPTION {
            return Err("source window lacks the standard caption style");
        }
        match attr::<u32>(hwnd, DWMWA_CLOAKED) {
            Some(0) => Ok(()),
            Some(_) => Err("source window is cloaked by Windows"),
            None => Err("Windows could not verify whether the source is cloaked"),
        }
    }
}
// If any visible foreign window sits between the lens and the source (or we
// cannot certify the z-order), the single-window image is not the background.
fn uncovered(src: isize, own: isize, sheets: &[Rect]) -> std::result::Result<(), &'static str> {
    let mut window = unsafe { GetTopWindow(std::ptr::null_mut()) };
    for _ in 0..1024 {
        let id = window as isize;
        if id == src {
            return Ok(());
        }
        if id == 0 {
            break;
        }
        if id != own && !crate::overlay::gpui_acrylic::is_ambient_shadow(own, id) && unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 } {
            match attr::<u32>(id, DWMWA_CLOAKED) {
                None => return Err("could not verify window stacking"),
                Some(0) => {
                    let rect = bounds(id).ok_or("could not verify overlapping window bounds")?;
                    if sheets.iter().any(|s| rect.intersects(*s)) {
                        return Err("another visible window overlaps the sample");
                    }
                }
                _ => {}
            }
        }
        window = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    Err("source not found in the visible window stack")
}
// The monitor path never samples a Nex-owned window in the padded areas
// unless Windows confirms capture exclusion. Fail closed on unclear geometry.
// Windows independently honors exclusions and protected content of other apps.
pub(super) fn own_windows_excluded(sheets: &[Rect], retiring_shadow_owner: Option<isize>) -> bool {
    let current = unsafe { GetCurrentProcessId() };
    let mut window = unsafe { GetTopWindow(std::ptr::null_mut()) };
    for _ in 0..1024 {
        if window.is_null() { return true; }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        if pid == current && unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 } {
            let id = window as isize;
            match attr::<u32>(id, DWMWA_CLOAKED) {
                Some(0) => {
                    let Some(rect) = bounds(id) else { return false };
                    if sheets.iter().any(|s| rect.intersects(*s))
                        && !retiring_shadow_owner.is_some_and(|owner| {
                            crate::overlay::gpui_acrylic::is_ambient_shadow(owner, id)
                        })
                        && !crate::overlay::refraction::launcher::capture_excluded(id)
                    {
                        return false;
                    }
                }
                Some(_) => {}
                None => return false,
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
    pub(super) fn measure(
        hwnd: isize,
        own: isize,
        sheets: &[Rect],
    ) -> std::result::Result<Self, &'static str> {
        let id = same_source(hwnd).ok_or("no external source window")?;
        if !external_app(id.1) {
            return Err("source process is excluded or cannot be verified");
        }
        let s = Self {
            hwnd,
            id,
            bounds: bounds(hwnd).ok_or("could not verify source window bounds")?,
        };
        s.check_current(own, sheets)?;
        Ok(s)
    }
    pub(super) fn size(self) -> (u32, u32) {
        self.bounds.size().expect("measured nonempty window")
    }
    pub(super) fn check_current(
        self,
        own: isize,
        sheets: &[Rect],
    ) -> std::result::Result<(), &'static str> {
        if own == 0 || self.hwnd == own || same_source(self.hwnd) != Some(self.id) {
            return Err("source window changed or is not external");
        }
        normal_window(self.hwnd)?;
        if bounds(self.hwnd) != Some(self.bounds) || self.bounds.size().is_none() {
            return Err("source window bounds changed or are empty");
        }
        check_coverage(self.bounds, sheets)?;
        uncovered(self.hwnd, own, sheets)
    }
    pub(super) fn is_current(self, own: isize, sheets: &[Rect]) -> bool {
        self.check_current(own, sheets).is_ok()
    }
}
fn check_coverage(source: Rect, sheets: &[Rect]) -> std::result::Result<(), &'static str> {
    if sheets.is_empty() {
        return Err("no glass sample was requested");
    }
    if !sheets.iter().all(|&r| source.contains(r)) {
        return Err("source window does not cover the glass sample");
    }
    Ok(())
}

#[test]
fn glass_source_coverage_declines_a_sample_past_the_work_area() {
    let source = Rect { l: -1920, t: 30, r: 0, b: 1040 };
    let strip = Rect { l: -1300, t: 970, r: -600, b: 1039 };
    let padded = Rect { b: 1041, ..strip };
    let popup = Rect { l: -400, t: 30, r: -60, b: 265 };
    assert_eq!(check_coverage(source, &[strip, popup]), Ok(()));
    assert_eq!(check_coverage(source, &[strip, padded]),
        Err("source window does not cover the glass sample"));
    assert!(check_coverage(source, &[]).is_err());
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

    // Runs only on an explicitly provisioned Windows test desktop. The
    // fixture process owns a generated color pattern; no monitor is captured.
    #[test]
    #[ignore = "requires the generated Windows capture fixture"]
    fn gpui_dock_live_capture_smoke() {
        use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
        struct WinRt;
        impl Drop for WinRt {
            fn drop(&mut self) {
                unsafe { RoUninitialize() };
            }
        }

        let ready = std::env::var("NEX_TEST_DOCK_CAPTURE_FIXTURE").expect("fixture handoff");
        let raw = std::fs::read_to_string(ready).expect("fixture handoff file");
        let mut fields = raw.split_whitespace();
        let pid: u32 = fields.next().unwrap().parse().unwrap();
        let hwnd: isize = fields.next().unwrap().parse().unwrap();
        let mut title = [0u16; 64];
        let len = unsafe { GetWindowTextW(hwnd as _, title.as_mut_ptr(), title.len() as i32) };
        assert!(len > 0, "fixture window has no title");
        assert_eq!(String::from_utf16_lossy(&title[..len as usize]), "Nex synthetic capture fixture");
        assert_eq!(same_source(hwnd).map(|(_, p)| p), Some(pid));

        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.expect("Windows capture apartment");
        let _apartment = WinRt;
        let own = unsafe { GetDesktopWindow() } as isize;
        let b = bounds(hwnd).expect("visible fixture bounds");
        let sample = Rect { l: b.l + 24, t: b.b - 100, r: b.l + 320, b: b.b - 24 };
        let source = External::measure(hwnd, own, &[sample]).expect("fixture source eligibility");
        let gpu = Gpu::acquire(HWND(hwnd as _)).expect("live Windows D3D device");
        let capture = Capture::new(&gpu, source, || source.is_current(own, &[sample]))
            .expect("start scoped Windows Graphics Capture for fixture");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        loop {
            capture.frames.recv_deadline(deadline).expect("fixture did not produce a live frame");
            if let Some(frame) = capture.acquire().expect("read Windows capture frame") {
                let _texture = capture.texture(&frame).expect("live frame matches fixture bounds");
                source.check_current(own, &[sample]).expect("source remains eligible with capture running");
                frame.Close().expect("release live fixture frame");
                println!("NEX_DOCK_WGC_FIXTURE_FRAME size={:?}", source.size());
                break;
            }
        }
    }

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
