//! A transient owned label outside the clipped Dock. Growing the Dock itself
//! would resize the Glass surface and change its hit region on every hover.
use std::ptr::null_mut;
use std::sync::OnceLock;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT, SIZE},
    Graphics::{
        Gdi::*,
        GdiPlus::*,
    },
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::*,
    },
};

const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E200B;
const DIP_FONT: f32 = 12.5;
const DIP_HEIGHT: f32 = 28.;
const FONT_BYTES: &[u8] =
    include_bytes!("../../../../../assets/fonts/DM-Sans/DMSans-Medium.ttf");

static GDIP: OnceLock<usize> = OnceLock::new();

fn gdiplus() {
    let _ = GDIP.get_or_init(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0usize;
        GdiplusStartup(&mut token, &input, null_mut());
        token
    });
}

fn argb(color: gpui::Rgba) -> u32 {
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    (byte(color.a) << 24) | (byte(color.r) << 16) | (byte(color.g) << 8) | byte(color.b)
}

struct Face {
    collection: *mut GpFontCollection,
    family: *mut GpFontFamily,
    font: *mut GpFont,
}

impl Drop for Face {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_null() {
                GdipDeleteFont(self.font);
            }
            if !self.family.is_null() {
                GdipDeleteFontFamily(self.family);
            }
            if !self.collection.is_null() {
                GdipDeletePrivateFontCollection(&mut self.collection);
            }
        }
    }
}

impl Face {
    fn new(scale: f32) -> Option<Self> {
        gdiplus();
        unsafe {
            let mut face = Self {
                collection: null_mut(),
                family: null_mut(),
                font: null_mut(),
            };
            let mut collection = null_mut();
            let mut family = null_mut();
            if GdipNewPrivateFontCollection(&mut collection) == 0
                && GdipPrivateAddMemoryFont(
                    collection,
                    FONT_BYTES.as_ptr() as *const std::ffi::c_void,
                    FONT_BYTES.len() as i32,
                ) == 0
                && GdipCreateFontFamilyFromName(windows_sys::w!("DM Sans"), collection, &mut family)
                    == 0
            {
                face.collection = collection;
                face.family = family;
            } else if !collection.is_null() {
                GdipDeletePrivateFontCollection(&mut collection);
            }
            if face.family.is_null()
                && GdipCreateFontFamilyFromName(
                    windows_sys::w!("Segoe UI"),
                    null_mut(),
                    &mut face.family,
                ) != 0
            {
                return None;
            }
            if GdipCreateFont(
                face.family,
                DIP_FONT * scale,
                FontStyleRegular,
                UnitPixel,
                &mut face.font,
            ) != 0
            {
                if !face.family.is_null() {
                    GdipDeleteFontFamily(face.family);
                    face.family = null_mut();
                }
                if !face.collection.is_null() {
                    GdipDeletePrivateFontCollection(&mut face.collection);
                }
                if GdipCreateFontFamilyFromName(
                    windows_sys::w!("Segoe UI"),
                    null_mut(),
                    &mut face.family,
                ) != 0
                    || GdipCreateFont(
                        face.family,
                        DIP_FONT * scale,
                        FontStyleRegular,
                        UnitPixel,
                        &mut face.font,
                    ) != 0
                {
                    return None;
                }
            }
            Some(face)
        }
    }
}

fn string_format(align: StringAlignment) -> *mut GpStringFormat {
    unsafe {
        let mut format = null_mut();
        if GdipCreateStringFormat(0, 0, &mut format) != 0 {
            return null_mut();
        }
        GdipSetStringFormatAlign(format, align);
        GdipSetStringFormatLineAlign(format, StringAlignmentCenter);
        GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
        GdipSetStringFormatFlags(format, StringFormatFlagsNoWrap);
        format
    }
}

fn measure(text: &[u16], face: &Face) -> i32 {
    unsafe {
        let mut bitmap = null_mut();
        let mut graphics = null_mut();
        if GdipCreateBitmapFromScan0(
            1,
            1,
            0,
            PIXEL_FORMAT_32BPP_PARGB,
            null_mut(),
            &mut bitmap,
        ) != 0
        {
            return 0;
        }
        if GdipGetImageGraphicsContext(bitmap as *mut GpImage, &mut graphics) != 0 {
            GdipDisposeImage(bitmap as *mut GpImage);
            return 0;
        }
        let format = string_format(StringAlignmentNear);
        let layout = RectF {
            X: 0.,
            Y: 0.,
            Width: 10_000.,
            Height: 1_000.,
        };
        let mut bounds = RectF::default();
        let mut fitted = 0;
        let mut lines = 0;
        let ok = !format.is_null()
            && GdipMeasureString(
                graphics,
                text.as_ptr(),
                text.len() as i32,
                face.font,
                &layout,
                format,
                &mut bounds,
                &mut fitted,
                &mut lines,
            ) == 0;
        if !format.is_null() {
            GdipDeleteStringFormat(format);
        }
        GdipDeleteGraphics(graphics);
        GdipDisposeImage(bitmap as *mut GpImage);
        if ok { bounds.Width.ceil() as i32 } else { 0 }
    }
}

fn round_rect(left: f32, top: f32, width: f32, height: f32, radius: f32) -> *mut GpPath {
    unsafe {
        let mut path = null_mut();
        if GdipCreatePath(FillModeWinding, &mut path) != 0 {
            return null_mut();
        }
        let r = radius.min(width / 2.).min(height / 2.);
        if r <= 0. {
            GdipAddPathRectangle(path, left, top, width, height);
        } else {
            let d = r * 2.;
            let right = left + width - d;
            let bottom = top + height - d;
            GdipAddPathArc(path, left, top, d, d, 180., 90.);
            GdipAddPathArc(path, right, top, d, d, 270., 90.);
            GdipAddPathArc(path, right, bottom, d, d, 0., 90.);
            GdipAddPathArc(path, left, bottom, d, d, 90., 90.);
            GdipClosePathFigure(path);
        }
        path
    }
}

fn draw(
    bits: *mut std::ffi::c_void,
    width: i32,
    height: i32,
    text: &[u16],
    face: &Face,
    scale: f32,
    theme: crate::overlay::gpui_theme::Theme,
) {
    unsafe {
        let mut bitmap = null_mut();
        if GdipCreateBitmapFromScan0(
            width,
            height,
            width * 4,
            PIXEL_FORMAT_32BPP_PARGB,
            bits as *const u8,
            &mut bitmap,
        ) != 0
        {
            return;
        }
        let mut graphics = null_mut();
        if GdipGetImageGraphicsContext(bitmap as *mut GpImage, &mut graphics) != 0 {
            GdipDisposeImage(bitmap as *mut GpImage);
            return;
        }
        GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
        GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAliasGridFit);
        GdipGraphicsClear(graphics, 0);

        let w = width as f32;
        let h = height as f32;
        let radius = h / 2.;
        let path = round_rect(0., 0., w, h, radius);
        if !path.is_null() {
            let mut fill = null_mut();
            if GdipCreateSolidFill(argb(theme.bg_raised), &mut fill) == 0 {
                GdipFillPath(graphics, fill as *mut GpBrush, path);
                GdipDeleteBrush(fill as *mut GpBrush);
            }
            GdipDeletePath(path);
        }
        let border = round_rect(0.5, 0.5, (w - 1.).max(0.), (h - 1.).max(0.), (radius - 0.5).max(0.));
        if !border.is_null() {
            let mut pen = null_mut();
            if GdipCreatePen1(argb(theme.border_strong), scale.max(1.), UnitPixel, &mut pen) == 0 {
                GdipDrawPath(graphics, pen, border);
                GdipDeletePen(pen);
            }
            GdipDeletePath(border);
        }
        let format = string_format(StringAlignmentCenter);
        if !format.is_null() {
            let pad = 11. * scale;
            let layout = RectF {
                X: pad,
                Y: 0.,
                Width: (w - pad * 2.).max(0.),
                Height: h,
            };
            let mut fill = null_mut();
            if GdipCreateSolidFill(argb(theme.text_dim), &mut fill) == 0 {
                GdipDrawString(
                    graphics,
                    text.as_ptr(),
                    text.len() as i32,
                    face.font,
                    &layout,
                    format,
                    fill as *mut GpBrush,
                );
                GdipDeleteBrush(fill as *mut GpBrush);
            }
            GdipDeleteStringFormat(format);
        }
        GdipDeleteGraphics(graphics);
        GdipDisposeImage(bitmap as *mut GpImage);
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
    width: i32,
    height: i32,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}
impl Drop for Label {
    fn drop(&mut self) {
        unsafe {
            if GetWindow(self.hwnd, GW_OWNER) == self.owner && !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                DeleteDC(self.dc);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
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
        theme: crate::overlay::gpui_theme::Theme,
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
            let face = Face::new(scale)?;
            let size = measure(&text[..text.len() - 1], &face);
            if size <= 0 {
                return None;
            }
            let work = info.rcWork;
            let (x, y, width, height) = super::model::label_bounds(
                center, top, size, scale, work.left, work.right, work.top,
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
            // The pill draws its own hairline; disable DWM's system border
            // which otherwise appears as a second line along the top edge.
            use windows_sys::Win32::Graphics::Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_DONOTROUND, DwmSetWindowAttribute,
            };
            let round = DWMWCP_DONOTROUND;
            DwmSetWindowAttribute(
                hwnd as _,
                DWMWA_WINDOW_CORNER_PREFERENCE as _,
                &round as *const _ as _,
                4,
            );
            let none: u32 = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(
                hwnd as _,
                DWMWA_BORDER_COLOR as _,
                &none as *const _ as _,
                4,
            );
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                DestroyWindow(hwnd);
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DestroyWindow(hwnd);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            if old.is_null() || old as isize == -1 {
                DeleteObject(bitmap);
                DeleteDC(dc);
                DestroyWindow(hwnd);
                return None;
            }
            std::ptr::write_bytes(bits as *mut u8, 0, (width * height * 4) as usize);
            draw(
                bits,
                width,
                height,
                &text[..text.len() - 1],
                &face,
                scale,
                theme,
            );
            if crate::overlay::refraction::launcher::capture_excluded(raw) {
                crate::overlay::refraction::set_capture_exclusion(hwnd as isize, true);
            }
            Some(Self {
                hwnd,
                owner,
                x,
                y,
                lift: dip(4.),
                width,
                height,
                dc,
                bitmap,
                old,
            })
        }
    }
    pub(super) fn show(&self, progress: f32) {
        unsafe {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (progress.clamp(0., 1.) * 255.).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let dest = POINT {
                x: self.x,
                y: self.y + ((1. - progress) * self.lift as f32).round() as i32,
            };
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            if UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &dest,
                &size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) != 0
            {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    dest.x,
                    dest.y,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
                );
            }
        }
    }
}
