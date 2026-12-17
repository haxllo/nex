//! Render a size-specific profile per sheet, then copy
//! both premultiplied faces into one transparent composited frame.
//! Text ink is independent: e.g. a dark strip and bright popup can share
//! the same underlying app without either lending the other its ink.
use super::{
    Geometry, Plane, Presenter,
    launcher::{
        classic_unfolded_look,
        gate::{CoverToken, Ticket},
        palette::{self, Watch},
    },
};
use crate::overlay::refraction::{
    CORNER_RADIUS,
    glass_ps::{GlassPs, Look, SurfaceInk},
};
use std::time::Instant;
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};

// The strip is a thin control, not a miniature launcher. Keep the center
// registered to the backdrop as width changes; use the bounded Classic ray
// path only near its contour. The roomier picker still uses ClassicUnfolded.
fn strip_look() -> Look {
    Look {
        bezel: 0.44,
        max_bezel: 24.0,
        zoom: 1.0,
        blur: 1.0,
        dispersion: 0.0,
        saturate: 1.04,
        rim: 0.22,
        rim_width: 0.58,
        dock_bubble: true,
        ..classic_unfolded_look()
    }
}

struct Lens {
    shader: GlassPs,
    pixels: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    plane: Plane,
    ink: SurfaceInk,
    watch: Watch,
    ready: Option<CoverToken>,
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
            ready: None,
        })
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
            CORNER_RADIUS,
            dpi as f32 / 96.,
            look,
            &self.target,
            Some(&self.ink),
        );
        self.shader.unbind();
        result
    }

    fn vote(&mut self, receipt: &Ticket, now: Instant) -> Result<(), String> {
        let Some(held) = self.ink.tone() else {
            return Ok(());
        };
        if let Some((cover, since)) = self.watch.handoff {
            if receipt.protected_by(cover) {
                self.ready = Some(cover);
            } else if now.duration_since(since) >= palette::COVER_TIMEOUT
                && receipt.cancel_unpainted(cover, held)
            {
                self.watch.switched(now);
                super::native_dock::wake_if_open();
            }
            return Ok(());
        }
        if let Some(probe) = self.watch.pending {
            if now.duration_since(probe.queued) >= palette::PROBE_TIMEOUT {
                self.watch.pending.take();
            } else if let Some(result) = self.shader.poll_ink_probe(&self.ink)? {
                self.watch.hint(result, held, now);
            }
        }
        if let Some(next) = self.watch.ready(now)
            && let Some(cover) = receipt.arm_cover(next)
        {
            self.watch.handoff = Some((cover, now));
            super::native_dock::wake_if_open();
        } else if self.watch.start_probe(now) {
            self.shader.queue_ink_probe(&self.ink)?;
        }
        Ok(())
    }
}

pub(super) struct Composite {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    geometry: Geometry,
    looks: [Look; 2],
    lenses: [Option<Lens>; 2],
}

impl Composite {
    pub(super) fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        geometry: Geometry,
    ) -> Result<Self, String> {
        let mut lenses = [None, None];
        for (i, plane) in geometry.planes.into_iter().enumerate() {
            if let Some(p) = plane {
                lenses[i] = Some(Lens::new(device, context, p)?);
            }
        }
        Ok(Self {
            device: device.clone(),
            context: context.clone(),
            geometry,
            looks: [strip_look(), classic_unfolded_look()],
            lenses,
        })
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
                .map_err(|e| format!("Dock material output: {e}"))?;
            self.compose(&output, &rtv(&self.device, &output)?);
        }
        destination.present()
    }

    pub(super) fn acknowledge(&self, tickets: &[Option<Ticket>; 2]) -> Result<(), String> {
        for (lens, ticket) in self.lenses.iter().zip(tickets) {
            if let (Some(lens), Some(ticket)) = (lens, ticket) {
                let tone = lens.ink.tone().ok_or("missing Dock ink")?;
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

    pub(super) fn vote(&mut self, tickets: &[Option<Ticket>; 2]) -> Result<bool, String> {
        let now = Instant::now();
        for (lens, ticket) in self.lenses.iter_mut().zip(tickets) {
            if let (Some(lens), Some(ticket)) = (lens, ticket) {
                lens.vote(ticket, now)?;
            }
        }
        let switching = self
            .lenses
            .iter()
            .flatten()
            .any(|lens| lens.ready.is_some());
        if switching {
            // Mirrors the launcher: the owner has submitted solid cover
            // with new ink before a shader can change readable transfer.
            if unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } < 0 {
                return Err("could not flush Dock ink cover".into());
            }
            let mut drew = false;
            for (lens, ticket) in self.lenses.iter_mut().zip(tickets) {
                if let (Some(lens), Some(ticket)) = (lens, ticket)
                    && let Some(cover) = lens.ready.take()
                    && ticket.protected_by(cover)
                {
                    lens.shader.redraw_retained(&lens.target, cover.tone())?;
                    lens.ready = Some(cover);
                    drew = true;
                }
            }
            return Ok(drew);
        }
        Ok(false)
    }

    pub(super) fn finish_vote(&mut self, tickets: &[Option<Ticket>; 2]) {
        for (lens, ticket) in self.lenses.iter_mut().zip(tickets) {
            if let (Some(lens), Some(ticket)) = (lens, ticket)
                && let Some(cover) = lens.ready.take()
                && ticket.reveal_covered(cover)
            {
                lens.ink.set_tone(cover.tone());
                lens.watch.switched(Instant::now());
            }
        }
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
        .map_err(|e| format!("Dock material texture: {e}"))?;
    out.ok_or_else(|| "missing Dock material texture".into())
}

fn rtv(device: &ID3D11Device, texture: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView, String> {
    let mut target = None;
    unsafe { device.CreateRenderTargetView(texture, None, Some(&mut target)) }
        .map_err(|e| format!("Dock material view: {e}"))?;
    target.ok_or_else(|| "missing Dock material view".into())
}

#[cfg(test)]
mod tests;
