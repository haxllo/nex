//! A transient owned label outside the clipped Dock. Growing the Dock itself
//! would resize the Glass surface and change its hit region on every hover.
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::*,
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

fn font(scale: f32) -> HFONT {
    unsafe {
        CreateFontW(
            -(12.5 * scale).round() as i32,
            0,
            0,
            0,
            500,
            0,
            0,
            0,
            DEFAULT_CHARSET as _,
            0,
            0,
            ANTIALIASED_QUALITY as _,
            0,
            windows_sys::w!("Segoe UI"),
        )
    }
}

unsafe extern "system" fn paint(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    light: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as _,
            WM_NCHITTEST => HTTRANSPARENT as _,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                if !dc.is_null() {
                    let mut rect = RECT::default();
                    GetClientRect(hwnd, &mut rect);
                    let (bg, ink) = if light != 0 {
                        (0xfcfaf8, 0x2c211b)
                    } else {
                        (0x302924, 0xfffaf7)
                    };
                    SetDCBrushColor(dc, bg);
                    FillRect(dc, &rect, GetStockObject(DC_BRUSH));
                    let scale = GetDpiForWindow(hwnd) as f32 / 96.;
                    let pad = (9. * scale).round() as i32;
                    rect.left += pad;
                    rect.right -= pad;
                    let mut text = [0u16; 256];
                    let len = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
                    let face = font(scale);
                    let old = SelectObject(dc, face);
                    SetBkMode(dc, TRANSPARENT as _);
                    SetTextColor(dc, ink);
                    DrawTextW(
                        dc,
                        text.as_ptr(),
                        len,
                        &mut rect,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    SelectObject(dc, old);
                    DeleteObject(face);
                }
                EndPaint(hwnd, &ps);
                0
            }
            _ => DefSubclassProc(hwnd, msg, w, l),
        }
    }
}

// The GPUI foreground task owns the popup. Leaving the button cancels
// the task, including during the initial dwell or the reveal.
pub(super) struct Label {
    hwnd: HWND,
    owner: HWND,
    x: i32,
    y: i32,
    lift: i32,
}
impl Drop for Label {
    fn drop(&mut self) {
        unsafe {
            if GetWindow(self.hwnd, GW_OWNER) == self.owner && !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

pub(super) fn anchor(raw: isize, left: f32, right: f32) -> Option<(i32, i32)> {
    let mut cursor = POINT::default();
    let mut rect = RECT::default();
    let owner = raw as HWND;
    unsafe {
        if raw == 0
            || !super::hwnd::pointer_inside(raw)
            || GetCursorPos(&mut cursor) == 0
            || WindowFromPoint(cursor) != owner
            || GetWindowRect(owner, &mut rect) == 0
        {
            return None;
        }
        let scale = GetDpiForWindow(owner) as f32 / 96.;
        let x = rect.left + (left * scale).round() as i32;
        let end = rect.left + (right * scale).round() as i32;
        (x..end).contains(&cursor.x).then_some((
            (x + end) / 2,
            rect.bottom - (super::model::STRIP * scale).round() as i32,
        ))
    }
}

impl Label {
    pub(super) fn new(
        raw: isize,
        (center, top): (i32, i32),
        title: &str,
        light: bool,
    ) -> Option<Self> {
        let text: Vec<u16> = title
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect::<String>()
            .encode_utf16()
            .chain([0])
            .collect();
        if text.len() <= 1 {
            return None;
        }
        let owner = raw as HWND;
        unsafe {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(
                MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST),
                &mut info,
            ) == 0
            {
                return None;
            }
            let scale = GetDpiForWindow(owner) as f32 / 96.;
            let dip = |v: f32| (v * scale).round() as i32;
            let dc = GetDC(owner);
            if dc.is_null() {
                return None;
            }
            let face = font(scale);
            let old = SelectObject(dc, face);
            let mut size = SIZE::default();
            let ok = GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32 - 1, &mut size);
            SelectObject(dc, old);
            DeleteObject(face);
            ReleaseDC(owner, dc);
            if ok == 0 {
                return None;
            }
            let work = info.rcWork;
            let (x, y, width, height) = super::model::label_bounds(
                center, top, size.cx, scale, work.left, work.right, work.top,
            )?;
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                windows_sys::w!("STATIC"),
                text.as_ptr(),
                WS_POPUP,
                x,
                y,
                width,
                height,
                owner,
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if hwnd.is_null() {
                return None;
            }
            let label = Self {
                hwnd,
                owner,
                x,
                y,
                lift: dip(4.),
            };
            if SetWindowSubclass(hwnd, Some(paint), 1, light as usize) == 0 {
                return None;
            }
            if crate::overlay::refraction::launcher::capture_excluded(raw) {
                crate::overlay::refraction::set_capture_exclusion(hwnd as isize, true);
            }
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, dip(18.), dip(18.));
            if region.is_null() {
                return None;
            }
            if SetWindowRgn(hwnd, region, 0) == 0 {
                DeleteObject(region);
                return None;
            }
            Some(label)
        }
    }
    pub(super) fn show(&self, progress: f32) {
        unsafe {
            if SetLayeredWindowAttributes(self.hwnd, 0, (progress * 255.) as u8, LWA_ALPHA) != 0 {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    self.x,
                    self.y + ((1. - progress) * self.lift as f32).round() as i32,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
                );
            }
        }
    }
}
