//! Render the shared lens independently per sheet, then copy
//! both premultiplied faces into one transparent composited frame.
//! Text ink is independent: e.g. a dark strip and bright popup can share
//! the same underlying app without either lending the other its ink.
use super::{
    Geometry, MAX_SHEETS, Plane, Presenter,
    launcher::{
        liquid_look,
        gate::Ticket,
        palette::Watch,
    },
};
use crate::overlay::refraction::glass_ps::{GlassPs, Look, SurfaceInk};
use std::time::Instant;
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};

struct Lens {
    shader: GlassPs,
    pixels: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    plane: Plane,
    ink: SurfaceInk,
    watch: Watch,
}

impl Lens {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        plane: Plane,
    ) -> Result<Self, String> {
        let shader = GlassPs::new(device, context)?;
        let pixels = surface(device, plane.crop.panel)?;
        let target = rtv(device, &pixels)?;
        let ink = shader.surface_ink(None)?;
        Ok(Self {
            shader,
            pixels,
            target,
            plane,
            ink,
            watch: Watch::default(),
        })
    }

    fn retarget(&mut self, device: &ID3D11Device, plane: Plane) -> Result<(), String> {
        if self.plane.crop.panel != plane.crop.panel {
            let pixels = surface(device, plane.crop.panel)?;
            self.target = rtv(device, &pixels)?;
            self.pixels = pixels;
        }
        // Reuse the compiled shader and its samplers across every morph
        // frame. A new crop gets the same fresh scene qualification as a
        // newly constructed Lens, not the old crop's vote.
        self.ink = self.shader.surface_ink(None)?;
        self.watch = Watch::default();
        self.plane = plane;
        Ok(())
    }

    fn draw(&self, source: &ID3D11Texture2D, dpi: u32, look: &Look) -> Result<(), String> {
        let crop = self.plane.crop;
        let (w, h) = crop.size();
        let region = D3D11_BOX {
            left: crop.left,
            top: crop.top,
            right: crop.left + w,
            bottom: crop.top + h,
            front: 0,
            back: 1,
        };
        let result = self.shader.draw_with_surface_ink(
            source,
            Some(&region),
            crop.size(),
            crop.panel,
            crop.panel,
            0,
            crop.pad,
            self.plane.sheet.radius_dip as f32,
            dpi as f32 / 96.,
            look,
            &self.target,
            Some(&self.ink),
        );
        self.shader.unbind();
        result
    }

    fn vote(
        &mut self,
        receipt: &Ticket,
        now: Instant,
        wake: &(dyn Fn() + Send + Sync),
    ) -> Result<(), String> {
        if self.watch.update_liquid(&self.shader, &self.ink, receipt, now)? {
            wake();
        }
        Ok(())
    }
}

/// Shoulder width and optical corner radius of each sheet, CSS px, derived
/// from the sheet size and contour radius exactly as the shader's automatic
/// defaults do. Zero marks an absent sheet.
pub(super) fn lens_parameters(geometry: Geometry) -> [(f32, f32); MAX_SHEETS] {
    let scale = geometry.dpi as f32 / 96.0;
    let mut out = [(0.0f32, 0.0f32); MAX_SHEETS];
    for (i, plane) in geometry.planes.into_iter().enumerate() {
        let Some(plane) = plane else { continue };
        let half_w = plane.sheet.w as f32 / (2.0 * scale);
        let half_h = plane.sheet.h as f32 / (2.0 * scale);
        let half = half_w.min(half_h);
        let radius = (plane.sheet.radius_dip as f32).max(24.0).min(half);
        let width = 36.0f32.min(0.72 * half).min(1.32 * radius);
        out[i] = (width, radius);
    }
    out
}

pub(super) struct Composite {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    geometry: Geometry,
    looks: [Look; MAX_SHEETS],
    lenses: [Option<Lens>; MAX_SHEETS],
}

impl Composite {
    pub(super) fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        geometry: Geometry,
    ) -> Result<Self, String> {
        let mut lenses: [Option<Lens>; MAX_SHEETS] = std::array::from_fn(|_| None);
        for (i, plane) in geometry.planes.into_iter().enumerate() {
            if let Some(p) = plane {
                lenses[i] = Some(Lens::new(device, context, p)?);
            }
        }
        let params = lens_parameters(geometry);
        let mut looks = std::array::from_fn(|_| liquid_look());
        for i in 0..MAX_SHEETS {
            if lenses[i].is_some() {
                looks[i].liquid_width = params[i].0;
                looks[i].liquid_radius = params[i].1;
            }
        }
        Ok(Self {
            device: device.clone(),
            context: context.clone(),
            geometry,
            looks,
            lenses,
        })
    }

    /// Geometry updates keep the device and compiled per-sheet shaders warm.
    /// Only changed crop/target resources and palette receipts are replaced.
    pub(super) fn retarget(&mut self, geometry: Geometry) -> Result<(), String> {
        for (i, plane) in geometry.planes.into_iter().enumerate() {
            let slot = &mut self.lenses[i];
            if let Some(p) = plane {
                match slot {
                    Some(lens) => lens.retarget(&self.device, p)?,
                    None => *slot = Some(Lens::new(&self.device, &self.context, p)?),
                }
            } else {
                *slot = None;
            }
        }
        self.geometry = geometry;
        self.looks = std::array::from_fn(|_| liquid_look());
        self.set_lens_parameters(lens_parameters(geometry));
        Ok(())
    }

    /// Publish explicit lens parameters for each sheet so a resize can
    /// interpolate the shoulder width and optical corner radius.
    pub(super) fn set_lens_parameters(&mut self, params: [(f32, f32); MAX_SHEETS]) {
        for (i, (width, radius)) in params.into_iter().enumerate() {
            if self.lenses[i].is_some() && width > 0.0 {
                self.looks[i].liquid_width = width;
                self.looks[i].liquid_radius = radius;
            }
        }
    }

    /// The lens parameters currently published to the shader.
    pub(super) fn current_lens_parameters(&self) -> [(f32, f32); MAX_SHEETS] {
        std::array::from_fn(|i| (self.looks[i].liquid_width, self.looks[i].liquid_radius))
    }

    pub(super) fn draw(&self, source: &ID3D11Texture2D) -> Result<(), String> {
        for (lens, look) in self.lenses.iter().zip(&self.looks) {
            if let Some(lens) = lens {
                lens.draw(source, self.geometry.dpi, look)?;
            }
        }
        Ok(())
    }

    fn compose(&self, out: &ID3D11Texture2D, target: &ID3D11RenderTargetView) {
        unsafe {
            self.context.ClearRenderTargetView(target, &[0.; 4]);
            for lens in self.lenses.iter().flatten() {
                let p = lens.plane.sheet;
                self.context
                    .CopySubresourceRegion(out, 0, p.x, p.y, 0, &lens.pixels, 0, None);
            }
        }
    }

    pub(super) fn present(&self, destination: &Presenter) -> Result<(), String> {
        {
            let output: ID3D11Texture2D = unsafe { destination.swapchain.GetBuffer(0) }
                .map_err(|e| format!("glass material output: {e}"))?;
            self.compose(&output, &rtv(&self.device, &output)?);
        }
        destination.present()
    }

    pub(super) fn acknowledge(&self, tickets: &[Option<Ticket>]) -> Result<(), String> {
        for (lens, ticket) in self.lenses.iter().zip(tickets) {
            if let (Some(lens), Some(ticket)) = (lens, ticket) {
                let tone = lens.ink.tone().ok_or("missing glass ink")?;
                ticket.acknowledge(tone);
            }
        }
        Ok(())
    }

    pub(super) fn note_frame(&mut self, stamp: i64, now: Instant) {
        for lens in self.lenses.iter_mut().flatten() {
            lens.watch.note_frame(stamp, now);
        }
    }

    pub(super) fn vote(
        &mut self,
        tickets: &[Option<Ticket>],
        wake: &(dyn Fn() + Send + Sync),
    ) -> Result<(), String> {
        let now = Instant::now();
        for (lens, ticket) in self.lenses.iter_mut().zip(tickets) {
            if let (Some(lens), Some(ticket)) = (lens, ticket) {
                lens.vote(ticket, now, wake)?;
            }
        }
        Ok(())
    }
}

fn descriptor(size: (u32, u32)) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        ..Default::default()
    }
}

fn surface(device: &ID3D11Device, size: (u32, u32)) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as _,
        ..descriptor(size)
    };
    let mut out = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }
        .map_err(|e| format!("glass material texture: {e}"))?;
    out.ok_or_else(|| "missing glass material texture".into())
}

fn rtv(device: &ID3D11Device, texture: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView, String> {
    let mut target = None;
    unsafe { device.CreateRenderTargetView(texture, None, Some(&mut target)) }
        .map_err(|e| format!("glass material view: {e}"))?;
    target.ok_or_else(|| "missing glass material view".into())
}

#[cfg(test)]
mod tests;
