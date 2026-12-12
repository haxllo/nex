//! CIQ-393: real glass in the lower DirectComposition layer of the *same* GPUI
//! strip HWND. Never register an AppBar, raise a window, or start a duplicator.
//! Only the worker creates, draws and releases the device objects.
use super::*;
use std::sync::{Mutex, atomic::AtomicUsize};
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;

#[path = "native_lens_policy.rs"]
mod policy;
pub(super) use policy::FrameStamp;
pub(in crate::overlay) use policy::Key;
pub(in crate::overlay) use policy::Status;
use policy::{Palette, Receipt};
static TOKEN: AtomicUsize = AtomicUsize::new(0);
static REQUEST: Mutex<Option<Arc<Request>>> = Mutex::new(None);

struct Request {
    key: Key,
    after: i64,
    wake: Box<dyn Fn() + Send + Sync>,
    alive: Arc<AtomicBool>,
    receipt: Mutex<Receipt>,
}

impl Key {
    fn current(self) -> bool {
        use windows_sys::Win32::{
            Foundation::{POINT, RECT},
            Graphics::Gdi::ClientToScreen,
            UI::{
                HiDpi::GetDpiForWindow,
                WindowsAndMessaging::{GetClientRect, GetPropW},
            },
        };
        if self.owner == 0
            || self.content == 0
            || self.token == 0
            || BAR_SYS.load(Ordering::Acquire) != self.owner
            || BAR_LOOK.load(Ordering::Acquire) >> 24 != 0
        {
            return false;
        }
        // NexBarGen is installed by bar::native::window on our own GPUI HWND.
        unsafe {
            if GetPropW(self.content as _, windows::core::w!("NexBarGen").as_ptr()) as usize
                != self.token
            {
                return false;
            }
            [self.owner, self.content].into_iter().all(|h| {
                let mut r = RECT::default();
                let mut p = POINT::default();
                let dpi = GetDpiForWindow(h as _);
                dpi == self.dpi
                    && dpi != 0
                    && GetClientRect(h as _, &mut r) != 0
                    && ClientToScreen(h as _, &mut p) != 0
                    && self.x == p.x
                    && self.y == p.y
                    && r.right == self.w
                    && self.h == super::super::bar::bar_height_px(dpi)
                    && if h == self.content {
                        r.bottom == self.h
                    } else {
                        r.bottom >= self.h
                    }
            })
        }
    }
}

/// The native HWND is newly made for this generation, and is destroyed (not
/// recycled as an opaque surface) on exit. No other window's affinity changes.
pub(in crate::overlay) fn exclude_content(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if !super::set_capture_exclusion(hwnd, true) {
        return false;
    }
    // GetWindowDisplayAffinity is documented only for layered HWNDs. Do not
    // require it on a no-redirection DirectComposition HWND, but reject a
    // contradictory result on any system which can report one.
    let mut observed = 0u32;
    unsafe {
        GetWindowDisplayAffinity(hwnd as _, &mut observed) == 0
            || observed == WDA_EXCLUDEFROMCAPTURE
    }
}

pub(in crate::overlay) struct Lease(Arc<Request>);

impl Lease {
    /// Only after the companion has gone and the retained page's validated
    /// popup-only region excludes the strip. A fresh post-flush desktop frame
    /// is required; a pre-exclusion held mirror may still contain our text.
    pub(in crate::overlay) fn begin(
        key: Key,
        alive: Arc<AtomicBool>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<Self> {
        use windows_sys::Win32::{
            Graphics::Dwm::DwmFlush, System::Performance::QueryPerformanceCounter,
        };
        let mut slot = REQUEST.lock().ok()?;
        if slot.is_some() || !alive.load(Ordering::Acquire) || !key.current() || !super::enabled() {
            return None;
        }
        let mut after = 0;
        if unsafe { DwmFlush() } < 0
            || unsafe { QueryPerformanceCounter(&mut after) } == 0
            || after <= 0
        {
            return None;
        }
        let req = Arc::new(Request {
            key,
            after,
            wake: Box::new(wake),
            alive,
            receipt: Mutex::new(Receipt::new()),
        });
        *slot = Some(req.clone());
        TOKEN.store(key.token, Ordering::Release);
        Some(Self(req))
    }
    pub(in crate::overlay) fn status(&self) -> Status {
        self.0
            .receipt
            .lock()
            .map(|r| r.status(Instant::now()))
            .unwrap_or(Status::Failed)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut slot = REQUEST.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|r| Arc::ptr_eq(r, &self.0)) {
            TOKEN.store(0, Ordering::Release);
            *slot = None;
        }
    }
}

#[derive(Default)]
pub(super) struct Worker {
    req: Option<Arc<Request>>,
    pane: Option<Pane>,
    failed: bool,
    last_pixels: i64,
}
impl Worker {
    pub(super) fn poll(&mut self) {
        let token = TOKEN.load(Ordering::Acquire);
        if self.req.as_ref().map_or(0, |r| r.key.token) == token {
            return;
        }
        // Never look up or modify an expired HWND. Dropping the COM interface
        // removes its exact lower target, even if Windows reused the address.
        self.pane = None;
        self.failed = false;
        self.last_pixels = 0;
        self.req = if token == 0 {
            None
        } else {
            REQUEST.lock().ok().and_then(|r| r.clone())
        };
    }
    fn fail(&mut self, reason: &str) {
        if let Some(r) = self.req.as_ref()
            && !self.failed
        {
            self.failed = true;
            if let Ok(mut st) = r.receipt.lock() {
                st.fail();
            }
            (r.wake)();
            crate::logging::warn(&format!("[nex][bar] native lens unavailable: {reason}"));
        }
        // Keep the last valid composed layer under the controls while the owner
        // cloaks them and restores the WebView, then drop it in poll(). No more
        // frames are drawn to a failed or revoked generation.
    }
    pub(super) fn reset(&mut self) {
        if self.pane.is_some() {
            self.fail("capture/device changed");
        }
    }
    pub(super) fn static_poll(&mut self) {
        if let Some(r) = self.req.as_ref()
            && self.pane.is_some()
            && !self.failed
        {
            if r.alive.load(Ordering::Acquire) && r.key.current() && !glass_failed() {
                if let Ok(mut st) = r.receipt.lock() {
                    st.pulse(Instant::now());
                }
            } else {
                self.fail("strip, worker or owner changed");
            }
        }
    }
    pub(super) fn needs_first(&self, timestamp: i64) -> bool {
        !self.failed
            && self.pane.is_none()
            && self.req.as_ref().is_some_and(|r| timestamp > r.after)
    }
    pub(super) fn requested(&self) -> bool {
        TOKEN.load(Ordering::Acquire) != 0
    }
    pub(super) fn frame(
        &mut self,
        gpu: &Gpu,
        cap: &Capture,
        texture: &ID3D11Texture2D,
        timestamp: i64,
    ) {
        self.poll();
        let Some(r) = self.req.as_ref() else {
            return;
        };
        if self.failed {
            return;
        }
        if !r.alive.load(Ordering::Acquire) || !r.key.current() || glass_failed() {
            self.fail("strip, worker or owner changed");
            return;
        }
        if timestamp <= r.after || timestamp == self.last_pixels {
            self.static_poll();
            return;
        }
        let Some(origin) = r.key.crop(
            (cap.origin_x, cap.origin_y),
            (cap.frame_w, cap.frame_h),
            cap.unrotated,
        ) else {
            self.fail("strip not fully on duplicated output");
            return;
        };
        let size = (r.key.w as u32, r.key.h as u32);
        let result = (|| {
            if self.pane.is_none() {
                self.pane = Some(Pane::new(gpu, HWND(r.key.content as _), size)?);
            }
            if !r.alive.load(Ordering::Acquire) || !r.key.current() {
                return Err("late strip generation".into());
            }
            self.pane
                .as_mut()
                .unwrap()
                .draw(texture, origin, size, r.key.dpi)
        })();
        match result {
            Ok(palette) if r.alive.load(Ordering::Acquire) && r.key.current() => {
                self.last_pixels = timestamp;
                if let Ok(mut st) = r.receipt.lock() {
                    let now = Instant::now();
                    let changed = st.status(now) != Status::Ready(palette);
                    st.present(palette, now);
                    drop(st);
                    if changed {
                        (r.wake)();
                    }
                }
            }
            Err(e) => self.fail(&e),
            _ => self.fail("generation changed while presenting"),
        }
    }
}

struct Pane {
    presenter: Presenter,
    painter: Painter,
}
impl Pane {
    fn new(gpu: &Gpu, hwnd: HWND, size: (u32, u32)) -> Result<Self, String> {
        // GPUI 0.2.2 owns the upper target. An occupied lower target or
        // unavailable shader is an error, never permission to replace chrome.
        let presenter = Presenter::create(&gpu.device, hwnd, size.0, size.1, false)?;
        Ok(Self {
            presenter,
            painter: Painter::new(gpu, size)?,
        })
    }
    fn draw(
        &mut self,
        mirror: &ID3D11Texture2D,
        origin: (u32, u32),
        size: (u32, u32),
        dpi: u32,
    ) -> Result<Palette, String> {
        let target = unsafe { self.presenter.swapchain.GetBuffer::<ID3D11Texture2D>(0) }
            .map_err(|e| e.to_string())?;
        let palette = self.painter.draw(mirror, origin, size, dpi, &target)?;
        self.presenter.present()?;
        Ok(palette)
    }
}
struct Painter {
    ps: glass_ps::GlassPs,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    crop: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    sample: ID3D11Texture2D,
    sample_rtv: ID3D11RenderTargetView,
    stage: ID3D11Texture2D,
    reading: bool,
    next_sample: Instant,
    material: Material,
}
impl Painter {
    fn new(gpu: &Gpu, (w, h): (u32, u32)) -> Result<Self, String> {
        let device = gpu.device.clone();
        let context = gpu.context.clone();
        let ps = glass_ps::GlassPs::new(&device, &context)?;
        let crop = frame_texture(
            &device,
            w,
            h,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_SHADER_RESOURCE.0 as _,
            0,
        )?;
        let sample = frame_texture(
            &device,
            SAMPLE_W,
            SAMPLE_H,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as _,
            0,
        )?;
        let stage = frame_texture(
            &device,
            SAMPLE_W,
            SAMPLE_H,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as _,
        )?;
        let (mut srv, mut sample_rtv) = (None, None);
        unsafe {
            device
                .CreateShaderResourceView(&crop, None, Some(&mut srv))
                .map_err(|e| e.to_string())?;
            device
                .CreateRenderTargetView(&sample, None, Some(&mut sample_rtv))
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            ps,
            device,
            context,
            crop,
            srv: srv.ok_or("no crop view")?,
            sample,
            sample_rtv: sample_rtv.ok_or("no sample view")?,
            stage,
            reading: false,
            next_sample: Instant::now(),
            material: Material {
                luma: None,
                floor: None,
                material: PanelMaterial::Lens,
                worst_dark: 0.,
                worst_light: 0.,
                light: false,
                pending: None,
                flipped_at: None,
                fresh: true,
            },
        })
    }
    fn draw(
        &mut self,
        mirror: &ID3D11Texture2D,
        (x, y): (u32, u32),
        size: (u32, u32),
        dpi: u32,
        target: &ID3D11Texture2D,
    ) -> Result<Palette, String> {
        let (w, h) = size;
        let src = D3D11_BOX {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
            front: 0,
            back: 1,
        };
        unsafe {
            self.context
                .CopySubresourceRegion(&self.crop, 0, 0, 0, 0, mirror, 0, Some(&src));
        }
        let now = Instant::now();
        let first = self.material.luma.is_none();
        if !self.reading && now >= self.next_sample {
            self.ps
                .sample_grid(&self.srv, &self.sample_rtv, size, (SAMPLE_W, SAMPLE_H));
            unsafe {
                self.context.CopyResource(&self.stage, &self.sample);
            }
            self.reading = true;
            self.next_sample = now + Duration::from_millis(250);
        }
        if self.reading {
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            // The tiny first sample is needed before revealing controls. All
            // steady-state readbacks are nonblocking and kept entirely local.
            let flags = if first {
                0
            } else {
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32
            };
            match unsafe {
                self.context
                    .Map(&self.stage, 0, D3D11_MAP_READ, flags, Some(&mut map))
            } {
                Ok(()) => {
                    let mut pixels = [0u8; (SAMPLE_W * SAMPLE_H * 4) as usize];
                    for (i, row) in pixels.chunks_exact_mut((SAMPLE_W * 4) as usize).enumerate() {
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                map.pData.cast::<u8>().add(i * map.RowPitch as usize),
                                row.as_mut_ptr(),
                                row.len(),
                            );
                        }
                    }
                    unsafe {
                        self.context.Unmap(&self.stage, 0);
                    }
                    self.reading = false;
                    self.material.update(&pixels);
                }
                Err(e)
                    if !first
                        && e.code()
                            == windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING => {}
                Err(e) => return Err(format!("lens sample: {e}")),
            }
        }
        let (r, g, b, a) = self.material.wash();
        let mut rtv = None;
        unsafe {
            self.device
                .CreateRenderTargetView(target, None, Some(&mut rtv))
        }
        .map_err(|e| e.to_string())?;
        // The shader clamps edge samples to the reserved band. No shadow
        // margin, popup pixels, neighbouring HWNDs, or click region below it.
        self.ps.draw(
            &self.crop,
            size,
            size,
            size,
            0,
            0,
            0.,
            dpi as f32 / 96.,
            &glass_ps::Look::bar([r, g, b, a]),
            &rtv.ok_or("no lens target")?,
        )?;
        self.ps.unbind();
        Ok(Palette {
            light: self.material.light,
            ink: self.material.ink(),
        })
    }
}

#[cfg(test)]
#[path = "native_lens_gpu_test.rs"]
mod gpui_native_lens_gpu_tests;
