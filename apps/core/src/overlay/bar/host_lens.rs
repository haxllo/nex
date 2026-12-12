//! CIQ-351: Glass samples the desktop **before** an input-transparent underlay
//! is painted. Both the GPUI and WebView controls are above that underlay. Never
//! sample a composited monitor frame (which can already contain Nex's clock).
mod effect;
mod optics;
use crate::overlay::refraction::bar_plane::Park;
use std::time::{Duration, Instant};
use windows::{
    System::{DispatcherQueue, DispatcherQueueController},
    UI::{
        Color,
        Composition::{
            CompositionEffectFactory, CompositionEffectFactoryLoadStatus, Compositor,
            Desktop::DesktopWindowTarget,
        },
    },
    Win32::{
        Foundation::{
            E_FAIL, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT,
            WPARAM,
        },
        Graphics::Dwm::{
            DWMWA_USE_HOSTBACKDROPBRUSH, DwmIsCompositionEnabled, DwmSetWindowAttribute,
        },
        Graphics::Gdi::ClientToScreen,
        System::WinRT::{
            Composition::ICompositorDesktopInterop, CreateDispatcherQueueController,
            DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
        },
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{Interface, Result, w},
};
use windows_future::{AsyncStatus, IAsyncAction};
use windows_numerics::Vector2;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Band {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    dpi: u32,
    light: bool,
}
impl Band {
    fn read(owner: HWND, light: bool) -> Option<Self> {
        let mut rect = RECT::default();
        unsafe { GetClientRect(owner, &mut rect) }.ok()?;
        let mut origin = POINT::default();
        if !unsafe { ClientToScreen(owner, &mut origin) }.as_bool() {
            return None;
        }
        let dpi = unsafe { GetDpiForWindow(owner) };
        let width = rect.right.checked_sub(rect.left)?;
        let height = super::bar_height_px(dpi);
        (dpi > 0 && width > 0 && height > 0 && rect.bottom.checked_sub(rect.top)? >= height)
            .then_some(Self {
                x: origin.x,
                y: origin.y,
                width,
                height,
                dpi,
                light,
            })
    }
}
unsafe extern "system" fn backdrop_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as _),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as _),
        WM_ERASEBKGND => LRESULT(1), // no GDI surface anywhere on the material HWND
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}
struct Underlay(HWND);
impl Drop for Underlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
struct Lens {
    target: DesktopWindowTarget,
    compositor: Compositor,
    pending: Option<IAsyncAction>,
    factories: Vec<CompositionEffectFactory>,
    started: Instant,
    band: Band,
    surface: Underlay,
}
impl Drop for Lens {
    fn drop(&mut self) {
        let _ = self.target.Close();
    }
}
impl Lens {
    fn new(owner: HWND, b: Band, parent_compositor: Option<&Compositor>) -> Result<Self> {
        // A transient menu shares the strip's compositor and UI dispatcher;
        // do not construct another compositor or dispatcher on each open.
        let popup = parent_compositor.is_some();
        let class = w!("NexCompositorStripMaterial");
        let inst = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? }.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(backdrop_proc),
            hInstance: inst,
            lpszClassName: class,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&wc) } == 0
            && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS
        {
            return Err(windows::core::Error::from_win32());
        }
        let surface = Underlay(unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                class,
                None,
                WS_POPUP | WS_DISABLED,
                b.x,
                b.y,
                b.width,
                b.height,
                None,
                None,
                Some(inst),
                None,
            )?
        });
        if popup {
            // Same GDI rounding as the WebView presenter, not the 420-DIP page canvas.
            let shape = super::region::Region {
                strip: super::region::BoxPx(0, 0, 0, 0),
                popup: Some(super::region::BoxPx(0, 0, b.width, b.height)),
            };
            if !super::region::install(surface.0, shape, super::region::corner_px(b.dpi)) {
                return Err(E_FAIL.into());
            }
        }
        let on = 1i32;
        unsafe {
            DwmSetWindowAttribute(
                surface.0,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &on as *const _ as _,
                4,
            )?;
            // Place the hidden HWND at the right z-position *before* the first commit.
            SetWindowPos(
                surface.0,
                Some(owner),
                b.x,
                b.y,
                b.width,
                b.height,
                SWP_NOACTIVATE,
            )?;
        }
        let c = match parent_compositor {
            Some(c) => c.clone(),
            None => Compositor::new()?,
        };
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(surface.0, false)?
        };
        let root = c.CreateContainerVisual()?;
        let size = Vector2 {
            X: b.width as f32,
            Y: b.height as f32,
        };
        root.SetSize(size)?;
        let children = root.Children()?;
        let bg = c.CreateHostBackdropBrush()?;
        let center = c.CreateSpriteVisual()?;
        center.SetSize(size)?;
        center.SetBrush(&bg)?;
        children.InsertAtTop(&center)?;
        let mut factories = Vec::with_capacity(if popup { 12 } else { 6 });
        for horizontal in [false, true] {
            if horizontal && !popup {
                break;
            }
            let span = if horizontal { b.width } else { b.height };
            for s in optics::segments(span as _, b.dpi) {
                let vis = c.CreateSpriteVisual()?;
                vis.SetSize(size)?;
                let clip = if horizontal {
                    c.CreateInsetClipWithInsets(s.top, 0., size.X - s.bottom, 0.)?
                } else {
                    c.CreateInsetClipWithInsets(0., s.top, 0., size.Y - s.bottom)?
                };
                vis.SetClip(&clip)?;
                let (factory, brush) = effect::rim(&c, &bg, horizontal, s.scale, s.offset)?;
                vis.SetBrush(&brush)?;
                factories.push(factory);
                children.InsertAtTop(&vis)?;
            }
        }
        // Strong enough for either end of a moving wallpaper. Only design tokens,
        // never pixels read back from the user's desktop, decide text/tint.
        let wash = c.CreateSpriteVisual()?;
        wash.SetSize(size)?;
        let color = if b.light {
            Color {
                A: 168,
                R: 250,
                G: 248,
                B: 246,
            }
        } else {
            Color {
                A: 180,
                R: 17,
                G: 19,
                B: 24,
            }
        };
        wash.SetBrush(&c.CreateColorBrushWithColor(color)?)?;
        children.InsertAtTop(&wash)?;
        target.SetRoot(&root)?;
        let pending = Some(c.RequestCommitAsync()?);
        Ok(Self {
            target,
            compositor: c,
            factories,
            pending,
            started: Instant::now(),
            band: b,
            surface,
        })
    }
    fn poll(&mut self, anchor: HWND) -> Result<()> {
        let mut reveal = false;
        if let Some(commit) = &self.pending {
            match commit.Status()? {
                AsyncStatus::Started if self.started.elapsed() < Duration::from_secs(3) => {
                    return Ok(());
                }
                AsyncStatus::Completed => {
                    commit.GetResults()?;
                    for f in &self.factories {
                        match f.LoadStatus()? {
                            CompositionEffectFactoryLoadStatus::Success => (),
                            CompositionEffectFactoryLoadStatus::Pending
                                if self.started.elapsed() < Duration::from_secs(3) =>
                            {
                                return Ok(());
                            }
                            _ => return Err(E_FAIL.into()),
                        }
                    }
                    self.factories.clear();
                    self.pending = None;
                    reveal = true;
                }
                _ => return Err(E_FAIL.into()),
            }
        }
        // The owner itself can be re-raised for a popup. Repair our own
        // z-order only, never move a foreign application or reserve a second edge.
        if reveal || unsafe { GetWindow(self.surface.0, GW_HWNDPREV) }.ok() != Some(anchor) {
            unsafe {
                SetWindowPos(
                    self.surface.0,
                    Some(anchor),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )?;
            }
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Controller {
    // Both planes share the same one AppBar lease. The popup is below the strip
    // plane, and both planes are below the presenter and native foreground.
    popup: Option<Lens>,
    popup_retry: Option<(Band, Instant)>,
    pane: Option<Lens>,
    park: Option<Park>,
    queue: Option<DispatcherQueueController>,
    retry: Option<(Band, Instant)>,
    capability: Option<(Instant, bool)>,
}
impl Controller {
    pub fn clear(&mut self) {
        self.popup = None;
        self.popup_retry = None;
        self.pane = None;
        self.park = None;
        self.retry = None;
        self.capability = None;
    }
    pub fn failed(&self) -> bool {
        self.retry.is_some() && !self.ready()
    }
    pub fn ready(&self) -> bool {
        self.pane.as_ref().is_some_and(|p| p.pending.is_none())
    }
    /// Only the successfully installed, unclipped popup shape may become Glass.
    /// Its own HWND receives no input; the existing page continues to own all actions.
    pub fn sync_popup(&mut self, exact: Option<(super::region::BoxPx, u32)>) -> bool {
        let target = self
            .pane
            .as_ref()
            .filter(|p| p.pending.is_none())
            .and_then(|p| {
                let (super::region::BoxPx(l, t, r, b), dpi) = exact?;
                let strip = p.band;
                if dpi != strip.dpi || l < 0 || t < strip.height || r > strip.width {
                    return None;
                }
                let width = r.checked_sub(l).filter(|w| *w > 0)?;
                let height = b.checked_sub(t).filter(|h| *h > 0)?;
                let band = Band {
                    x: strip.x.checked_add(l)?,
                    y: strip.y.checked_add(t)?,
                    width,
                    height,
                    dpi,
                    light: strip.light,
                };
                Some((p.surface.0, &p.compositor, band))
            });
        let Some((anchor, compositor, b)) = target else {
            self.popup = None;
            self.popup_retry = None;
            return false;
        };
        if self.popup.as_ref().is_some_and(|p| p.band != b) {
            self.popup = None;
        }
        if self
            .popup_retry
            .is_some_and(|(old, t)| old == b && Instant::now() < t)
        {
            return false;
        }
        let attempt = (|| -> Result<bool> {
            if self.popup.is_none() {
                self.popup = Some(Lens::new(anchor, b, Some(compositor))?);
            }
            let p = self.popup.as_mut().ok_or(E_FAIL)?;
            let pending = p.pending.is_some();
            p.poll(anchor)?;
            if pending && p.pending.is_none() {
                crate::logging::info("[nex][bar] compositor lens committed below rounded popup");
            }
            Ok(p.pending.is_none())
        })();
        match attempt {
            Ok(ready) => {
                self.popup_retry = None;
                ready
            }
            Err(e) => {
                if self.popup_retry.is_none_or(|(old, _)| old != b) {
                    crate::logging::warn(&format!(
                        "[nex][bar] popup lens unavailable ({e}); keeping menu solid"
                    ));
                }
                self.popup = None;
                self.popup_retry = Some((b, Instant::now() + Duration::from_secs(5)));
                false
            }
        }
    }
    pub fn order_for(&mut self, owner: HWND, content: Option<HWND>) -> bool {
        let Some(anchor) = optics::lower(owner, content, |h| {
            unsafe { GetWindow(h, GW_HWNDNEXT) }.ok()
        }) else {
            self.pane = None;
            return false;
        };
        self.pane
            .as_mut()
            .is_some_and(|p| p.poll(anchor).is_ok() && p.pending.is_none())
    }
    pub fn update(&mut self, owner: HWND, content: Option<HWND>, selected: bool, light: bool) {
        if !selected {
            self.clear();
            return;
        }
        let Some(b) = Band::read(owner, light) else {
            self.pane = None;
            return;
        };
        if self.pane.as_ref().is_some_and(|p| p.band != b) {
            self.pane = None;
        }
        // This one fixed token is exclusive to the one shell reservation.
        // An acrylic/native generation can only take it after this lease drops.
        if self.park.is_none() {
            self.park = Park::request(usize::MAX);
        }
        if self.park.as_ref().is_none_or(|p| !p.ready()) {
            self.pane = None;
            return;
        }
        if self
            .retry
            .is_some_and(|(old, t)| old == b && Instant::now() < t)
        {
            return;
        }
        let attempt = (|| -> Result<()> {
            let now = Instant::now();
            if self.capability.is_none_or(|(next, _)| now >= next) {
                let ok = crate::overlay::refraction::configured_enabled()
                    && crate::overlay::platform::transparency_enabled()
                    && unsafe { DwmIsCompositionEnabled() }?.as_bool()
                    && !high_contrast();
                self.capability = Some((now + Duration::from_secs(1), ok));
            }
            if !self.capability.is_some_and(|(_, ok)| ok) {
                return Err(E_FAIL.into());
            }
            let anchor = optics::lower(owner, content, |h| {
                unsafe { GetWindow(h, GW_HWNDNEXT) }.ok()
            })
            .ok_or(E_FAIL)?;
            if self.pane.is_none() {
                if self.queue.is_none() && DispatcherQueue::GetForCurrentThread().is_err() {
                    let options = DispatcherQueueOptions {
                        dwSize: size_of::<DispatcherQueueOptions>() as _,
                        threadType: DQTYPE_THREAD_CURRENT,
                        apartmentType: DQTAT_COM_NONE,
                    };
                    self.queue = Some(unsafe { CreateDispatcherQueueController(options) }?);
                }
                self.pane = Some(Lens::new(anchor, b, None)?);
            }
            let p = self.pane.as_mut().ok_or(E_FAIL)?;
            let was_pending = p.pending.is_some();
            p.poll(anchor)?;
            if was_pending && p.pending.is_none() {
                crate::logging::info("[nex][bar] compositor lens committed below foreground");
            }
            Ok(())
        })();
        if let Err(e) = attempt {
            if self.pane.take().is_some() || self.retry.is_none() {
                crate::logging::warn(&format!(
                    "[nex][bar] compositor lens unavailable ({e}); using solid strip"
                ));
            }
            self.retry = Some((b, Instant::now() + Duration::from_secs(5)));
        } else {
            self.retry = None
        }
    }
}
fn high_contrast() -> bool {
    use windows_sys::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
    };
    let mut value = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as _,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            value.cbSize,
            &mut value as *mut _ as _,
            0,
        ) == 0
            || value.dwFlags & HCF_HIGHCONTRASTON != 0
    }
}
