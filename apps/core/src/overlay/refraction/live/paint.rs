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
    /// Allocated pixel capacity of `pixels`; rounded up so a directional
    /// morph does not create a new D3D texture and RTV every frame.
    capacity: (u32, u32),
    plane: Plane,
    ink: SurfaceInk,
    watch: Watch,
    menu: Option<(SurfaceInk, Watch)>,
}

fn capacity(panel: (u32, u32)) -> (u32, u32) {
    (
        panel.0.max(1).next_power_of_two(),
        panel.1.max(1).next_power_of_two(),
    )
}

// Compare menu bounds in backdrop pixels, not the enclosing union. Strip
// width animations don't need to requalify an unmoved, fixed-width menu.
fn menu_bounds(plane: Plane) -> Option<(u64, u32, u32, u32)> {
    let sheet = plane.sheet;
    let crate::overlay::dock_shape::SheetShape::DockUnion {
        menu_w, strip_h, box_x, box_y, box_w, box_h, ..
    } = sheet.shape
    else {
        return None;
    };
    let crop = plane.crop;
    if box_w > 0 {
        // Offset form: bounds are the morphing box itself.
        return Some((
            2 * u64::from(crop.left + crop.pad + box_x),
            crop.top + crop.pad + box_y,
            box_w,
            box_h,
        ));
    }
    Some((
        2 * u64::from(crop.left + crop.pad) + u64::from(sheet.w - menu_w),
        crop.top + crop.pad,
        menu_w,
        sheet.h - strip_h,
    ))
}

impl Lens {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        plane: Plane,
    ) -> Result<Self, String> {
        let shader = GlassPs::new(device, context)?;
        let capacity = capacity(plane.crop.panel);
        let pixels = surface(device, capacity)?;
        let target = rtv(device, &pixels)?;
        let ink = shader.surface_ink(None)?;
        let menu = plane.sheet.shape.is_union().then(|| shader.dock_menu_ink()).transpose()?;
        Ok(Self {
            shader,
            pixels,
            target,
            capacity,
            plane,
            ink,
            watch: Watch::default(),
            menu: menu.map(|ink| (ink, Watch::default())),
        })
    }

    fn retarget(&mut self, device: &ID3D11Device, plane: Plane) -> Result<(), String> {
        let (w, h) = plane.crop.panel;
        if w > self.capacity.0 || h > self.capacity.1 {
            let capacity = (
                self.capacity.0.max(w.next_power_of_two()),
                self.capacity.1.max(h.next_power_of_two()),
            );
            let pixels = surface(device, capacity)?;
            self.target = rtv(device, &pixels)?;
            self.pixels = pixels;
            self.capacity = capacity;
        }
        // Reuse the compiled shader, samplers, ink classifier and palette
        // watch across every morph frame. Recreating the ink classifier used
        // to compile a pixel shader and block on a GPU readback each frame.
        if !plane.sheet.shape.is_union() {
            self.menu = None;
        } else if let Some((ink, watch)) = &mut self.menu {
            if menu_bounds(self.plane) != menu_bounds(plane) {
                ink.requalify_placement();
                *watch = Watch::default();
            }
        } else {
            self.menu = Some((self.shader.dock_menu_ink()?, Watch::default()));
        }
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
        let sheet = self.plane.sheet;
        let output = (sheet.w, sheet.h);
        let mut look = *look;
        if output != crop.panel {
            look.sample_offset = (sheet.x, sheet.y);
        }
        if let crate::overlay::dock_shape::SheetShape::DockUnion {
            menu_w,
            strip_w,
            strip_h,
            box_x,
            box_y,
            box_w,
            box_h,
        } = sheet.shape
        {
            let scale = dpi as f32 / 96.0;
            if box_w > 0 {
                // Offset form: the morphing box in sheet-local CSS px,
                // centre relative to the sheet centre (the shader's `p`).
                let (sw, sh) = (sheet.w as f32 / scale, sheet.h as f32 / scale);
                look.union_shape = [
                    strip_w as f32 / (2.0 * scale),
                    0.0,
                    strip_h as f32 / scale,
                    2.0,
                ];
                look.panel_shape = [
                    (box_x + box_w / 2) as f32 / scale - sw / 2.0,
                    (box_y + box_h / 2) as f32 / scale - sh / 2.0,
                    box_w as f32 / (2.0 * scale),
                    box_h as f32 / (2.0 * scale),
                ];
            } else {
                look.union_shape = [
                    menu_w as f32 / (2.0 * scale),
                    strip_w as f32 / (2.0 * scale),
                    (sheet.h.saturating_sub(strip_h)) as f32 / scale,
                    1.0,
                ];
            }
        }
        let result = self.shader.draw_with_surface_ink(
            source,
            Some(&region),
            crop.size(),
            output,
            output,
            0,
            crop.pad,
            self.plane.sheet.radius_dip as f32,
            dpi as f32 / 96.,
            &look,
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
    fade: f32,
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
            fade: 1.0,
            looks,
            lenses,
        })
    }

    pub(super) fn set_fade(&mut self, fade: f32) {
        self.fade = fade.clamp(0.0, 1.0);
        for look in &mut self.looks {
            look.fade = self.fade;
        }
    }

    /// Geometry updates keep the device and compiled per-sheet shaders warm.
    /// Only changed crop/target resources and palette receipts are replaced.
    pub(super) fn retarget(&mut self, geometry: Geometry, fade: f32) -> Result<(), String> {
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
        self.set_fade(fade);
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
                let (w, h) = (p.w, p.h);
                let region = D3D11_BOX {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                    front: 0,
                    back: 1,
                };
                self.context.CopySubresourceRegion(
                    out,
                    0,
                    p.x,
                    p.y,
                    0,
                    &lens.pixels,
                    0,
                    Some(&region),
                );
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

    pub(super) fn menu_needs_ink(&self) -> bool {
        self.lenses[0].as_ref().and_then(|lens| lens.menu.as_ref())
            .is_some_and(|(ink, _)| ink.needs_qualification())
    }

    pub(super) fn acknowledge(&self, tickets: &[Option<Ticket>]) -> Result<(), String> {
        for (lens, ticket) in self.lenses.iter().zip(tickets) {
            if let (Some(lens), Some(ticket)) = (lens, ticket) {
                let tone = lens.ink.tone().ok_or("missing glass ink")?;
                ticket.acknowledge(tone);
            }
        }
        if let (Some(lens), Some(ticket)) = (&self.lenses[0], &tickets[1])
            && let Some((ink, _)) = &lens.menu
            && (ticket.pending() || ink.needs_qualification())
        {
            let tone = lens.shader.qualify_dock_menu_ink(ink)?;
            if let Some(held) = ticket.ink() {
                ticket.switch_ink(held, tone);
            } else {
                ticket.acknowledge(tone);
            }
        }
        Ok(())
    }

    pub(super) fn note_frame(&mut self, stamp: i64, now: Instant) {
        for lens in self.lenses.iter_mut().flatten() {
            lens.watch.note_frame(stamp, now);
            if let Some((_, watch)) = &mut lens.menu {
                watch.note_frame(stamp, now);
            }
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
        if let (Some(lens), Some(ticket)) = (&mut self.lenses[0], &tickets[1])
            && let Some((ink, watch)) = &mut lens.menu
            && ticket.ink().is_some()
            && !ink.needs_qualification()
            && watch.update_liquid(&lens.shader, ink, ticket, now)?
        {
            wake();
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
