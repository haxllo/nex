//! The panel's material as one pixel shader, ported from the glass this one is
//! measured against (`glass.hlsl`, MIT, after tomacco/amazing-glass).
//!
//! Why a shader and not the effect graph: the previous path composited a
//! *bitmap mask* into the backdrop and left the window shape to a GDI region.
//! Both are quantised — a mask is only as fine as the bitmap it was baked from,
//! and a region has no anti-aliasing at all — so a corner could only ever be as
//! smooth as the mesh it was rasterised into, and every attempt to make the
//! radius larger made that steppiness more obvious. Here the coverage of the
//! silhouette is arithmetic done per pixel (`saturate(D * scale + 0.5)`, one
//! device pixel wide), so the corner is smooth at any radius, at any scale, and
//! costs nothing when the radius changes.
//!
//! The same pass does the whole look: the rim's bend (slope → incidence → Snell
//! → sideways shift over the thickness), dispersion, frost from a mip chain of
//! the backdrop, tint, the rim light, and the outer contact shadow. Nothing is
//! drawn by CSS and nothing is composited on the CPU.
//!
//! Passes, all full-screen triangles:
//! 1. `PSCrop` — copy the window plus padding out of the live desktop texture.
//! 2. `PSDown` ×n — 13-tap downsample, the frost pyramid.
//! 3. `PSGlass` — the material, into the composition swap chain's back buffer.

#![allow(dead_code)]

use std::{cell::Cell, ffi::c_void};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_FILTER, D3D11_FILTER_ANISOTROPIC,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_RENDER_TARGET_VIEW_DESC,
    D3D11_RENDER_TARGET_VIEW_DESC_0, D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_RTV, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC,
    D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_USAGE_STAGING,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    D3D11_RTV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_WAS_STILL_DRAWING, Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC}};

mod embedded {
    // Written by `build.rs`. Empty when the build machine could not run the
    // compiler: `GlassPs::new` then reports that instead of drawing nothing.
    pub const VS_MAIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vs_main.dxbc"));
    pub const PS_CROP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_crop.dxbc"));
    pub const PS_DOWN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_down.dxbc"));
    pub const PS_GLASS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_glass.dxbc"));
    #[cfg(test)]
    pub const PS_WEBVIEW_REFERENCE: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/ps_webview_reference.dxbc"));
    #[cfg(test)]
    pub const PS_CLASSIC_MAP: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/ps_classic_corner_map.dxbc"));
    pub const PS_INK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_ink.dxbc"));
}

/// Highest mip of the frost pyramid the shader will ask for.
const MAX_LEVELS: u32 = 9;

/// The look, in the shader's own units (CSS px, and fractions of the shape).
/// The numbers are the reference's preset for a window, with the frost and
/// saturation of this app's material.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// Thickness of the glass as a share of the rim width: how far a ray is
    /// carried sideways at the edge.
    pub depth: f32,
    /// Rim width as a fraction of the short side.
    pub bezel: f32,
    /// ...capped, CSS px.
    pub max_bezel: f32,
    pub zoom: f32,
    /// Colour split at the rim, as a fraction of the shift.
    pub dispersion: f32,
    /// Frost, a Gaussian's standard deviation in CSS px.
    pub blur: f32,
    pub saturate: f32,
    pub lum: f32,
    pub contrast: f32,
    /// Rim light gain.
    pub rim: f32,
    /// Rim light line width, CSS px.
    pub rim_width: f32,
    /// Inner dark line on the side away from the light.
    pub shade: f32,
    /// Light direction, degrees (y down: -135 is the top left).
    pub light: f32,
    /// Share of the frost left on the outermost ring, so the bend stays visible.
    pub rim_frost: f32,
    /// Keep the optical filter about the same width in output space even on
    /// the curved shoulder. Only enabled for the native launcher's lens.
    pub balance_frost: bool,
    /// Compact smoothing of the historical rounded-box direction only.
    pub classic_corner: bool,
    /// Bounded, one-to-one Classic sampling, independent of palette/light.
    pub classic_unfolded: bool,
    /// Per-profile live ink; the archived and original optical profiles keep their exact palette.
    pub live_ink: bool,
    /// Shared refractive shell profile with a source-colored rim.
    pub liquid: bool,
    /// Explicit Liquid shoulder width and optical corner radius, CSS px.
    /// Zero derives them from the sheet size and contour radius; the live
    /// engine publishes measured values so a resize can interpolate them.
    pub liquid_width: f32,
    pub liquid_radius: f32,
    pub tint: [f32; 4],
    /// Contact shadow: opacity at the outline, offset down, and reach, CSS px.
    pub shadow: [f32; 3],
    /// Whole-surface opacity, 0..=1, used by directional reveal and reverse.
    pub fade: f32,
    /// Output sheet origin within a larger, already validated client crop.
    pub sample_offset: (u32, u32),
    /// Dock + menu union sheet parameters: menu half width, strip half width,
    /// menu height (CSS px) and 1 when active. Zero for ordinary rounded sheets.
    pub union_shape: [f32; 4],
    /// Offset-union panel/pill boxes: centre offset from sheet centre, half extents (CSS px). Zero unless union_shape.w == 2.
    pub panel_shape: [f32; 4],
    pub pill_shape: [f32; 4],
}

impl Look {
    /// iOS-26-style clear glass: barely any frost, a thin lit rim, and the bend
    /// carried far enough in to be seen.
    pub fn clear(tint: [f32; 4]) -> Look {
        Look {
            depth: 2.4,
            bezel: 0.421,
            max_bezel: 44.0,
            zoom: 1.03,
            dispersion: 0.05,
            blur: 2.0,
            saturate: 1.32,
            lum: 1.0,
            contrast: 1.0,
            rim: 0.25,
            rim_width: 0.35,
            shade: 0.03,
            light: -135.0,
            rim_frost: 0.12,
            balance_frost: false,
            classic_corner: false,
            classic_unfolded: false,
            live_ink: false,
            liquid: false,
            liquid_width: 0.0,
            liquid_radius: 0.0,
            tint,
            shadow: [0.16, 2.0, 30.0],
            fade: 1.0,
            sample_offset: (0, 0),
            union_shape: [0.0; 4],
            panel_shape: [0.0; 4],
            pill_shape: [0.0; 4],
        }
    }

    /// The strip's lens: the panel's glass with a rim that a 30 px band can hold.
    ///
    /// `bezel` is a fraction of the shape's short side, so the panel's 0.421 - a
    /// band that is right on a 417 px panel - covers 21 of a strip's 30 px and
    /// bends the strip's own text. 0.15 is 4.5 px, which leaves a centred row
    /// clear of the bend on both edges and still reads as an edge.
    pub fn bar(tint: [f32; 4]) -> Look {
        Look {
            bezel: 0.15,
            ..Look::clear(tint)
        }
    }

    /// Acrylic: the same backdrop, the same silhouette, no lens.
    ///
    /// The bend (`depth`), the colour split (`dispersion`) and the middle zoom
    /// are zero here, so the shader's optics come out flat and the panel reads
    /// as a frosted sheet of what is behind it rather than as glass. The frost
    /// is deliberately much wider than the lens ever asks for — that wide, even
    /// blur is the whole look.
    ///
    /// There is **no rim light at all**. The lens rim is directional: it is lit
    /// from one corner and fades around the outline, so on a lens it reads as a
    /// bevel. On a flat sheet it reads as a border that is missing in places.
    /// Non-glass themes draw an even 1 px outline on the page instead (see
    /// `html.bg-acrylic #panel::after`), which is what a specular bevel is not.
    ///
    /// `rim_frost` is 1.0, which means "the frost is the same at the edge as in
    /// the middle". The lens drops it to 0.12 so the outermost ring samples the
    /// backdrop sharp and the bend stays visible; on a sheet with no bend that
    /// same term paints a ring of unblurred wallpaper around a frosted panel,
    /// which reads as a transparent rim.
    pub fn acrylic(tint: [f32; 4]) -> Look {
        Look {
            depth: 0.0,
            bezel: 0.421,
            max_bezel: 44.0,
            zoom: 1.0,
            dispersion: 0.0,
            blur: ACRYLIC_BLUR,
            saturate: 1.12,
            lum: 1.0,
            contrast: 0.98,
            rim: 0.0,
            rim_width: 0.0,
            shade: 0.0,
            light: -135.0,
            rim_frost: 1.0,
            balance_frost: false,
            classic_corner: false,
            classic_unfolded: false,
            live_ink: false,
            liquid: false,
            liquid_width: 0.0,
            liquid_radius: 0.0,
            tint,
            shadow: [0.16, 2.0, 30.0],
            fade: 1.0,
            sample_offset: (0, 0),
            union_shape: [0.0; 4],
            panel_shape: [0.0; 4],
            pill_shape: [0.0; 4],
        }
    }
}

/// Frost width for the acrylic material, CSS px. Wide enough to be the taskbar
/// kind of blur at any display scale; the pyramid clamps it if the panel is too
/// small to carry it.
pub const ACRYLIC_BLUR: f32 = 18.0;

/// Uniform blur for the live Glass lens, CSS px sigma. The shared Liquid look
/// (Dock strip and picker, Launcher, AppBar dropdowns) gives the whole backdrop
/// this much softening before the lens displacement and zoom: enough to calm a
/// busy wallpaper or window without frosting it like Acrylic ([`ACRYLIC_BLUR`]).
pub const LIQUID_BLUR: f32 = 2.0;

/// Backdrop magnification of the live Glass lens, applied before the lens
/// displacement: the background under every glass sheet is read slightly
/// larger than the screen, so the pane sits a touch closer than the desktop.
pub const LIQUID_ZOOM: f32 = 1.05;

impl Look {
    /// A solid surface: the strip's own colour, no backdrop at all.
    ///
    /// The opaque panel modes (black, white) must paint flat. The bar used to
    /// paint those from its page and park the pane, but the page's WebView2 child
    /// HWND is hidden by the browser itself whenever it syncs, so a strip that
    /// relied on the page being visible came back a transparent hole. The pane is
    /// the one painter that always works, so opaque modes are a material here:
    /// every optic term is zero (`depth` kills the bend and its rim), the frost is
    /// zero, and the tint is opaque, so the fragment comes out exactly `tint` at
    /// full alpha - a flat fill with the same silhouette and the same present path
    /// as the glass.
    pub fn solid(tint: [f32; 4]) -> Look {
        Look {
            depth: 0.0,
            bezel: 0.421,
            max_bezel: 44.0,
            zoom: 1.0,
            dispersion: 0.0,
            blur: 0.0,
            saturate: 1.0,
            lum: 1.0,
            contrast: 1.0,
            rim: 0.0,
            rim_width: 0.0,
            shade: 0.0,
            light: -135.0,
            rim_frost: 0.0,
            balance_frost: false,
            classic_corner: false,
            classic_unfolded: false,
            live_ink: false,
            liquid: false,
            liquid_width: 0.0,
            liquid_radius: 0.0,
            tint,
            // A solid strip casts nothing: the band below it is the app's own
            // title bar, and a shadow there was the CIQ-327 complaint.
            shadow: [0.0, 0.0, 0.0],
            fade: 1.0,
            sample_offset: (0, 0),
            union_shape: [0.0; 4],
            panel_shape: [0.0; 4],
            pill_shape: [0.0; 4],
        }
    }
}

/// The constant buffer, field for field with `cbuffer CB` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Cb {
    win: [f32; 4],
    reg: [f32; 4],
    shape: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    tint: [f32; 4],
    pass: [f32; 4],
    ext: [f32; 4],
    sub: [f32; 4],
    opt: [f32; 4],
    lens_a: [f32; 4],
    lens_b: [f32; 4],
    lens_c: [f32; 4],
    lens_t: [f32; 4],
    lens: [[f32; 4]; 3 * MAX_LENSES],
    classic: [f32; 4],
    liquid: [f32; 4],
    fade: [f32; 4],
    union: [f32; 4],
    panel: [f32; 4],
    pill: [f32; 4],
}

const MAX_LENSES: usize = 8;

/// The backdrop around the panel plus its frost pyramid.
struct Region {
    w: u32,
    h: u32,
    levels: u32,
    tex: ID3D11Texture2D,
    rtv: Vec<ID3D11RenderTargetView>,
    srv: Vec<ID3D11ShaderResourceView>,
    /// All levels at once, which is what the glass samples.
    full: ID3D11ShaderResourceView,
}

impl Region {
    unsafe fn new(dev: &ID3D11Device, w: u32, h: u32) -> Result<Region, String> {
        let levels = MAX_LEVELS.min(32 - w.min(h).leading_zeros()).max(1);
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe {
            dev.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: levels,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                },
                None,
                Some(&mut tex as *mut _),
            )
        }
        .map_err(|e| format!("[nex][glass] region texture failed: {e:?}"))?;
        let tex = tex.ok_or("region texture came back empty")?;
        let mut rtv = Vec::with_capacity(levels as usize);
        let mut srv = Vec::with_capacity(levels as usize);
        for mip in 0..levels {
            let mut r: Option<ID3D11RenderTargetView> = None;
            unsafe {
                dev.CreateRenderTargetView(
                    &tex,
                    Some(&D3D11_RENDER_TARGET_VIEW_DESC {
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_RTV { MipSlice: mip },
                        },
                    } as *const _),
                    Some(&mut r as *mut _),
                )
            }
            .map_err(|e| format!("[nex][glass] region rtv {mip} failed: {e:?}"))?;
            rtv.push(r.ok_or("region rtv came back empty")?);
            srv.push(unsafe { srv_mip(dev, &tex, mip, 1)? });
        }
        let full = unsafe { srv_mip(dev, &tex, 0, levels)? };
        Ok(Region { w, h, levels, tex, rtv, srv, full })
    }
}

unsafe fn srv_mip(
    dev: &ID3D11Device,
    tex: &ID3D11Texture2D,
    mip: u32,
    count: u32,
) -> Result<ID3D11ShaderResourceView, String> {
    let mut view: Option<ID3D11ShaderResourceView> = None;
    unsafe {
        dev.CreateShaderResourceView(
            tex,
            Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: mip,
                        MipLevels: count,
                    },
                },
            } as *const _),
            Some(&mut view as *mut _),
        )
    }
    .map_err(|e| format!("[nex][glass] region srv failed: {e:?}"))?;
    view.ok_or_else(|| "region srv came back empty".to_string())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InkTone {
    White = 1,
    Black = 2,
}

/// A 1×1 R8 surface holds only the categorical ink decision. Never stage
/// an image, RGB sample, histogram, or luma. Only a matching foreground
/// receipt can change the mode exposed on the composition swap chain.
pub(crate) struct SurfaceInk {
    ps: ID3D11PixelShader,
    result: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
    tone: Cell<Option<InkTone>>,
    requalify_placement: Cell<bool>,
    dock_menu: bool,
}

impl SurfaceInk {
    pub(crate) fn tone(&self) -> Option<InkTone> { self.tone.get() }
    pub(crate) fn set_tone(&self, next: InkTone) { self.tone.set(Some(next)); }
    pub(crate) fn requalify_placement(&self) { self.requalify_placement.set(true); }

    pub(super) fn needs_qualification(&self) -> bool {
        self.requalify_placement.get() || self.tone().is_none()
    }
}

pub struct GlassPs {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps_crop: ID3D11PixelShader,
    ps_down: ID3D11PixelShader,
    ps_glass: ID3D11PixelShader,
    cb: ID3D11Buffer,
    smp: ID3D11SamplerState,
    smp_ani: ID3D11SamplerState,
    /// The frost pyramid, rebuilt when the crop's size changes. In a cell
    /// because the engine draws from a `&self`.
    region: std::cell::RefCell<Option<Region>>,
    /// What the last frame was drawn for, so a steady frame can say so.
    crop_key: std::cell::Cell<Option<(u32, u32, u32, u32, u32, u32)>>,
    retained_glass: Cell<Option<Cb>>,
}

impl GlassPs {
    pub fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Result<GlassPs, String> {
        for (name, bytes) in [
            ("PSGlass", embedded::PS_GLASS),
            ("PSCrop", embedded::PS_CROP),
            ("PSDown", embedded::PS_DOWN),
            ("VSMain", embedded::VS_MAIN),
        ] {
            if bytes.is_empty() {
                return Err(format!(
                    "[nex][glass] {name} was not compiled at build time; the shader path is off"
                ));
            }
        }
        let vs = unsafe { shader_vs(dev, embedded::VS_MAIN)? };
        let ps_crop = unsafe { shader_ps(dev, embedded::PS_CROP, "PSCrop")? };
        let ps_down = unsafe { shader_ps(dev, embedded::PS_DOWN, "PSDown")? };
        let ps_glass = unsafe { shader_ps(dev, embedded::PS_GLASS, "PSGlass")? };
        let mut cb: Option<ID3D11Buffer> = None;
        unsafe {
            dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: std::mem::size_of::<Cb>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                    StructureByteStride: 0,
                },
                None,
                Some(&mut cb as *mut _),
            )
        }
        .map_err(|e| format!("[nex][glass] constant buffer failed: {e:?}"))?;
        let sampler = |filter: D3D11_FILTER, aniso: u32| D3D11_SAMPLER_DESC {
            Filter: filter,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy: aniso,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let (mut smp, mut smp_ani): (Option<ID3D11SamplerState>, Option<ID3D11SamplerState>) =
            (None, None);
        unsafe {
            dev.CreateSamplerState(
                &sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR, 1),
                Some(&mut smp as *mut _),
            )
            .map_err(|e| format!("[nex][glass] sampler failed: {e:?}"))?;
            dev.CreateSamplerState(
                &sampler(D3D11_FILTER_ANISOTROPIC, 16),
                Some(&mut smp_ani as *mut _),
            )
            .map_err(|e| format!("[nex][glass] anisotropic sampler failed: {e:?}"))?;
        }
        Ok(GlassPs {
            dev: dev.clone(),
            ctx: ctx.clone(),
            vs,
            ps_crop,
            ps_down,
            ps_glass,
            cb: cb.ok_or("constant buffer came back empty")?,
            smp: smp.ok_or("sampler came back empty")?,
            smp_ani: smp_ani.ok_or("anisotropic sampler came back empty")?,
            region: std::cell::RefCell::new(None),
            crop_key: std::cell::Cell::new(None),
            retained_glass: Cell::new(None),
        })
    }

    /// Only the native optical launcher creates this classifier, after the
    /// scope/visibility/exclusion checks for the already authorized session.
    pub(crate) fn surface_ink(&self, held: Option<InkTone>) -> Result<SurfaceInk, String> {
        self.make_ink(held, false)
    }

    pub(super) fn dock_menu_ink(&self) -> Result<SurfaceInk, String> {
        self.make_ink(None, true)
    }

    fn make_ink(&self, held: Option<InkTone>, dock_menu: bool) -> Result<SurfaceInk, String> {
        let ps = unsafe { shader_ps(&self.dev, embedded::PS_INK, "PSSurfaceInk")? };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 1, Height: 1, MipLevels: 1, ArraySize: 1,
            Format: DXGI_FORMAT_R8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_RENDER_TARGET.0 as _,
            ..Default::default()
        };
        let texture = |desc: &D3D11_TEXTURE2D_DESC| -> Result<ID3D11Texture2D, String> {
            let mut out = None;
            unsafe { self.dev.CreateTexture2D(desc, None, Some(&mut out)) }
                .map_err(|e| format!("ink surface: {e}"))?;
            out.ok_or_else(|| "missing ink surface".into())
        };
        let result = texture(&desc)?;
        let staging = texture(&D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING, BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _,
            ..desc
        })?;
        let mut target = None;
        unsafe { self.dev.CreateRenderTargetView(&result, None, Some(&mut target)) }
            .map_err(|e| format!("ink target: {e}"))?;
        Ok(SurfaceInk {
            ps, result, target: target.ok_or("missing ink target")?,
            staging, tone: Cell::new(held), requalify_placement: Cell::new(false), dock_menu,
        })
    }

    fn stage_ink(&self, ink: &SurfaceInk, srv: &ID3D11ShaderResourceView, cb: &Cb) {
        let mut vote = *cb;
        if cb.union[3] > 1.5 {
            // Offset Dock sheet: `uPanel` is the morphing pill/panel box,
            // `uUnion.x`/`uUnion.z` are the strip's half width and height.
            // Give the box and strip their own independent ink votes.
            let scale = cb.shape[3];
            if ink.dock_menu {
                vote.reg[0] += (cb.shape[0] + cb.panel[0] - cb.panel[2]) * scale;
                vote.reg[1] += (cb.shape[1] + cb.panel[1] - cb.panel[3]) * scale;
                vote.shape[0] = cb.panel[2];
                vote.shape[1] = cb.panel[3];
            } else {
                vote.reg[0] += (cb.shape[0] + cb.union[1] - cb.union[0]) * scale;
                vote.reg[1] += (2.0 * cb.shape[1] - cb.union[2]) * scale;
                vote.shape[0] = cb.union[0];
                vote.shape[1] = cb.union[2] * 0.5;
            }
        } else if cb.union[3] > 0.5 {
            // Vote in either the centered menu or the bottom strip. Change
            // only the ink pass's bounds, not the lens or source texture.
            let half_row = cb.union[if ink.dock_menu { 0 } else { 1 }];
            let menu_h = cb.union[2];
            vote.reg[0] += (cb.shape[0] - half_row) * cb.shape[3];
            vote.shape[0] = half_row;
            vote.shape[1] = if ink.dock_menu { menu_h * 0.5 } else { cb.shape[1] - menu_h * 0.5 };
            if !ink.dock_menu {
                vote.reg[1] += menu_h * cb.shape[3];
            }
        }
        unsafe {
            self.pass(&ink.ps, &ink.target, 1, 1, srv, &vote);
            self.unbind();
            self.ctx.CopyResource(&ink.staging, &ink.result);
            // This tiny copy can be the only command queued on a still
            // desktop. Submit it without a GPU wait so idle polling works.
            self.ctx.Flush();
        }
    }

    fn read_ink(&self, ink: &SurfaceInk, blocking: bool) -> Result<Option<InkTone>, String> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let flags = if blocking { 0 } else { D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32 };
        unsafe {
            match self.ctx.Map(&ink.staging, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) {
                Ok(()) => {}
                Err(e) if !blocking && e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                Err(e) => return Err(format!("ink readback: {e}")),
            }
            let category = *mapped.pData.cast::<u8>();
            self.ctx.Unmap(&ink.staging, 0);
            match category {
                0 => Ok(Some(InkTone::White)),
                255 => Ok(Some(InkTone::Black)),
                _ => Err("unrecognized binary optical ink vote".into()),
            }
        }
    }

    // Use the existing accepted, GPU-only crop. Caller only queues once
    // per fresh placement frame at bounded cadence, never after hide.
    pub(crate) fn queue_ink_probe(&self, ink: &SurfaceInk) -> Result<(), String> {
        let slot = self.region.borrow();
        let region = slot.as_ref().ok_or("no optical crop for ink vote")?;
        let mut cb = self.retained_glass.get().ok_or("no retained optical placement")?;
        cb.opt[2] = ink.tone().ok_or("no current optical ink")? as u8 as f32;
        self.stage_ink(ink, &region.full, &cb);
        Ok(())
    }

    pub(super) fn qualify_dock_menu_ink(&self, ink: &SurfaceInk) -> Result<InkTone, String> {
        let slot = self.region.borrow();
        let region = slot.as_ref().ok_or("no optical crop for Dock menu vote")?;
        let mut cb = self.retained_glass.get().ok_or("no retained Dock menu placement")?;
        cb.opt[2] = ink.tone().map_or(0.0, |tone| tone as u8 as f32);
        self.stage_ink(ink, &region.full, &cb);
        let tone = self.read_ink(ink, true)?.ok_or("missing Dock menu ink vote")?;
        ink.set_tone(tone);
        ink.requalify_placement.set(false);
        Ok(tone)
    }

    pub(crate) fn poll_ink_probe(&self, ink: &SurfaceInk) -> Result<Option<InkTone>, String> {
        self.read_ink(ink, false)
    }

    // Change the readable transfer, not the sampled source or optics.
    // This handles an already accepted static desktop without restarting
    // monitor capture or waiting for Windows to emit another frame.
    pub(crate) fn redraw_retained(&self, target: &ID3D11RenderTargetView, next: InkTone) -> Result<(), String> {
        let slot = self.region.borrow();
        let region = slot.as_ref().ok_or("no optical crop to repaint")?;
        let mut cb = self.retained_glass.get().ok_or("no retained optical placement")?;
        cb.opt[2] = next as u8 as f32;
        unsafe {
            self.ctx.ClearRenderTargetView(target, &[0.0; 4]);
            self.pass(&self.ps_glass, target, cb.win[0] as u32, cb.win[1] as u32, &region.full, &cb);
        }
        self.unbind();
        Ok(())
    }

    /// Draw the material into `target` (the composition swap chain's buffer).
    ///
    /// `source` is a pre-cropped texture or a live GPU surface with a
    /// `source_box`. In both cases `source_size` is the crop, including pad.
    ///
    /// `buffer` is the swap chain's size, which the window keeps at the largest
    /// panel it has shown, and `panel` is the size drawn now; both device px.
    /// The panel sits `margin` px inside the window on every side and the
    /// window's origin is the buffer's origin, so the material is offset from
    /// the buffer's centre by `sub` - the shader's "glass is a shape inside a
    /// larger window" case, which is what lets the shadow fall outside it.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        source: &ID3D11Texture2D,
        source_box: Option<&windows::Win32::Graphics::Direct3D11::D3D11_BOX>,
        source_size: (u32, u32),
        buffer: (u32, u32),
        panel: (u32, u32),
        margin: u32,
        pad: u32,
        radius_css: f32,
        scale: f32,
        look: &Look,
        target: &ID3D11RenderTargetView,
    ) -> Result<(), String> {
        self.draw_with_surface_ink(source, source_box, source_size, buffer, panel, margin,
            pad, radius_css, scale, look, target, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_with_surface_ink(
        &self,
        source: &ID3D11Texture2D,
        source_box: Option<&windows::Win32::Graphics::Direct3D11::D3D11_BOX>,
        source_size: (u32, u32),
        buffer: (u32, u32),
        panel: (u32, u32),
        margin: u32,
        pad: u32,
        radius_css: f32,
        scale: f32,
        look: &Look,
        target: &ID3D11RenderTargetView,
        ink: Option<&SurfaceInk>,
    ) -> Result<(), String> {
        self.draw_pass(source, source_box, source_size, buffer, panel, margin, pad, radius_css,
            scale, look, target, ink, &self.ps_glass)
    }

    #[cfg(test)]
    pub(super) fn classic_fixture_shader(&self, map: bool) -> Result<ID3D11PixelShader, String> {
        if map {
            unsafe { shader_ps(&self.dev, embedded::PS_CLASSIC_MAP, "PSClassicCornerMap") }
        } else {
            unsafe { shader_ps(&self.dev, embedded::PS_WEBVIEW_REFERENCE, "v3.5.2 PSGlass") }
        }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_classic_fixture(
        &self, source: &ID3D11Texture2D, source_size: (u32, u32), buffer: (u32, u32),
        panel: (u32, u32), margin: u32, pad: u32, radius_css: f32, scale: f32, look: &Look,
        target: &ID3D11RenderTargetView, shader: &ID3D11PixelShader,
    ) -> Result<(), String> {
        self.draw_pass(source, None, source_size, buffer, panel, margin, pad, radius_css,
            scale, look, target, None, shader)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_pass(
        &self,
        source: &ID3D11Texture2D,
        source_box: Option<&windows::Win32::Graphics::Direct3D11::D3D11_BOX>,
        source_size: (u32, u32),
        buffer: (u32, u32),
        panel: (u32, u32),
        margin: u32,
        pad: u32,
        radius_css: f32,
        scale: f32,
        look: &Look,
        target: &ID3D11RenderTargetView,
        ink: Option<&SurfaceInk>,
        profile_shader: &ID3D11PixelShader,
    ) -> Result<(), String> {
        let (rw, rh) = source_size;
        if rw == 0 || rh == 0 {
            return Err("[nex][glass] empty backdrop".into());
        }
        let mut slot = self.region.borrow_mut();
        let need_new = match slot.as_ref() {
            Some(r) => r.w != rw || r.h != rh,
            None => true,
        };
        if need_new {
            *slot = Some(unsafe { Region::new(&self.dev, rw, rh)? });
        }
        let region = slot.as_ref().ok_or("no region")?;

        unsafe {
            // One GPU copy into the pyramid. Do not retain a desktop mirror.
            let ctx = &self.ctx;
            ctx.CopySubresourceRegion(
                &region.tex, 0, 0, 0, 0, source, 0, source_box.map(std::ptr::from_ref),
            );
            // Frost pyramid.
            let mut w = rw;
            let mut h = rh;
            for level in 1..region.levels {
                let cb = Cb {
                    pass: [
                        1.0 / w as f32,
                        1.0 / h as f32,
                        (w / 2).max(1) as f32,
                        (h / 2).max(1) as f32,
                    ],
                    ..Cb::default()
                };
                self.pass(
                    &self.ps_down,
                    &region.rtv[level as usize],
                    (w / 2).max(1),
                    (h / 2).max(1),
                    &region.srv[(level - 1) as usize],
                    &cb,
                );
                w = (w / 2).max(1);
                h = (h / 2).max(1);
            }

            // The buffer still holds the previous frame outside the panel, and
            // the material's own area is the whole buffer now: start clear, so
            // the shadow's margin is not painted over an old picture.
            ctx.ClearRenderTargetView(target, &[0.0, 0.0, 0.0, 0.0]);
            // `glass_cb` reads the region's size, and this borrow is live: pass
            // the size rather than start a second borrow inside it.
            let mut cb =
                self.glass_cb(buffer, panel, margin, pad, radius_css, scale, look, (rw, rh));
            if let Some(ink) = ink {
                let prior = ink.tone();
                let requalify = ink.requalify_placement.replace(false);
                let tone = if let Some(tone) = prior.filter(|_| !requalify) {
                    tone
                } else {
                    // The first accepted image of a changed geometry must
                    // qualify its own palette before revealing. Use the
                    // old vote as hysteresis, not as the new crop’s ink.
                    // Only this one-byte geometry receipt may wait, and
                    // only on the optical worker, never for GPUI input.
                    cb.opt[2] = prior.map_or(0., |tone| tone as u8 as f32);
                    self.stage_ink(ink, &region.full, &cb);
                    let selected = self.read_ink(ink, true)?.ok_or("missing placement ink vote")?;
                    ink.tone.set(Some(selected));
                    selected
                };
                cb.opt[2] = tone as u8 as f32;
                self.retained_glass.set(look.live_ink.then_some(cb));
            } else {
                self.retained_glass.set(None);
            }
            self.pass(
                profile_shader,
                target,
                buffer.0,
                buffer.1,
                &region.full,
                &cb,
            );
            self.crop_key.set(Some((rw, rh, buffer.0, buffer.1, panel.0, panel.1)));
        }
        Ok(())
    }

    fn glass_cb(
        &self,
        buffer: (u32, u32),
        panel: (u32, u32),
        margin: u32,
        pad: u32,
        radius_css: f32,
        scale: f32,
        look: &Look,
        region_size: (u32, u32),
    ) -> Cb {
        let (rw, rh) = region_size;
        let (half_w, half_h) = (panel.0 as f32 / (2.0 * scale), panel.1 as f32 / (2.0 * scale));
        Cb {
            win: [buffer.0 as f32, buffer.1 as f32, rw as f32, rh as f32],
            reg: [look.sample_offset.0 as f32, look.sample_offset.1 as f32, rw as f32, rh as f32],
            // half sizes never quite zero: an empty shape covers no pixel
            shape: [half_w.max(1e-3), half_h.max(1e-3), radius_css, scale],
            a: [look.depth, look.bezel, look.max_bezel, look.zoom],
            b: [look.dispersion, look.blur, look.saturate, look.lum],
            c: [look.contrast, look.rim, look.rim_width, look.shade],
            d: [look.light, look.shadow[0], look.shadow[1], look.shadow[2]],
            tint: look.tint,
            pass: [0.0; 4],
            // x: NaN check (off), y: debug (off), z: pad that maps buffer px to
            // region px, w: smooth sampling
            ext: [0.0, 0.0, pad as f32 - margin as f32, 0.0],
            // Glass centre minus buffer centre: the panel's inset plus half its
            // own size, against half the buffer.
            sub: [
                margin as f32 + half_w * scale - buffer.0 as f32 * 0.5,
                margin as f32 + half_h * scale - buffer.1 as f32 * 0.5,
                0.0,
                0.0,
            ],
            // x: 0 = cut the corners here (the window itself does not round),
            // y: the share of the frost left at the edge
            opt: [0.0, look.rim_frost, 0.0, if look.balance_frost { 1.0 } else { 0.0 }],
            classic: [
                if look.classic_corner { 1.0 } else { 0.0 },
                if look.classic_unfolded { 1.0 } else { 0.0 },
                if look.live_ink { 1.0 } else { 0.0 },
                if look.liquid { 1.0 } else { 0.0 },
            ],
            liquid: [look.liquid_width, look.liquid_radius, 0.0, 0.0],
            fade: [look.fade.clamp(0.0, 1.0); 4],
            union: look.union_shape,
            panel: look.panel_shape,
            pill: look.pill_shape,
            ..Cb::default()
        }
    }

    unsafe fn pass(
        &self,
        ps: &ID3D11PixelShader,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        srv: &ID3D11ShaderResourceView,
        cb: &Cb,
    ) {
        let ctx = &self.ctx;
        unsafe {
            // Never bound for reading and writing at once.
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.UpdateSubresource(
                &self.cb,
                0,
                None,
                cb as *const Cb as *const c_void,
                0,
                0,
            );
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.smp.clone()), Some(self.smp_ani.clone())]));
            ctx.Draw(3, 0);
        }
    }

    /// Leave nothing bound, so a resize or a release of the swap chain is not
    /// held up by this context.
    pub fn unbind(&self) {
        unsafe {
            self.ctx.PSSetShaderResources(0, Some(&[None]));
            self.ctx.OMSetRenderTargets(None, None);
        }
    }
}

unsafe fn shader_vs(dev: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11VertexShader, String> {
    let mut vs: Option<ID3D11VertexShader> = None;
    unsafe { dev.CreateVertexShader(bytes, None, Some(&mut vs as *mut _)) }
        .map_err(|e| format!("[nex][glass] VSMain failed: {e:?}"))?;
    vs.ok_or_else(|| "[nex][glass] VSMain came back empty".to_string())
}

unsafe fn shader_ps(
    dev: &ID3D11Device,
    bytes: &[u8],
    entry: &str,
) -> Result<ID3D11PixelShader, String> {
    let mut ps: Option<ID3D11PixelShader> = None;
    unsafe { dev.CreatePixelShader(bytes, None, Some(&mut ps as *mut _)) }
        .map_err(|e| format!("[nex][glass] {entry} failed: {e:?}"))?;
    ps.ok_or_else(|| format!("[nex][glass] {entry} came back empty"))
}

#[cfg(test)]
mod tests {
    use super::{Look, ACRYLIC_BLUR, LIQUID_BLUR, LIQUID_ZOOM};

    /// Acrylic is the lens with its optics taken out. If any of these come back
    /// non-zero the material bends or splits colour again, which is glass, not
    /// acrylic (CIQ-294).
    #[test]
    fn acrylic_has_no_lens_optics() {
        let look = Look::acrylic([0.0, 0.0, 0.0, 0.2]);
        assert_eq!(look.depth, 0.0, "no sideways ray carry");
        assert_eq!(look.dispersion, 0.0, "no colour split");
        assert_eq!(look.zoom, 1.0, "no middle zoom");
        assert_eq!(look.shade, 0.0, "no inner dark line");
        // The lens rim is lit from one corner and fades around the outline. On
        // a flat sheet that is a border missing in places, so it is switched
        // off entirely and the page draws an even outline instead.
        assert_eq!(look.rim, 0.0, "no directional rim light");
        // 1.0 = frost is the same at the edge as in the middle. Anything less
        // leaves a ring of unblurred wallpaper around the panel.
        assert_eq!(look.rim_frost, 1.0, "uniform frost to the edge");
    }

    /// Pins the glass look. These are the values `Look::clear` has carried all
    /// along; the acrylic work was explicitly not allowed to move any of them,
    /// so this test is the guard: change a number here and glass changed too.
    #[test]
    fn lens_look_is_pinned() {
        let look = Look::clear([0.1, 0.2, 0.3, 0.4]);
        assert_eq!(look.depth, 2.4);
        assert_eq!(look.bezel, 0.421);
        assert_eq!(look.max_bezel, 44.0);
        assert_eq!(look.zoom, 1.03);
        assert_eq!(look.dispersion, 0.05);
        assert_eq!(look.blur, 2.0);
        assert_eq!(look.saturate, 1.32);
        assert_eq!(look.lum, 1.0);
        assert_eq!(look.contrast, 1.0);
        assert_eq!(look.rim, 0.25);
        assert_eq!(look.rim_width, 0.35);
        assert_eq!(look.shade, 0.03);
        assert_eq!(look.light, -135.0);
        assert_eq!(look.rim_frost, 0.12);
        assert_eq!(look.shadow, [0.16, 2.0, 30.0]);
        assert_eq!(look.tint, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(look.fade, 1.0);
    }

    /// The look asked for is a wide, even frost — much wider than the lens
    /// ever blurs — and it must stay inside what the frost pyramid can express.
    #[test]
    fn acrylic_frost_is_wider_than_the_lens_and_within_range() {
        let lens = Look::clear([0.0, 0.0, 0.0, 0.0]);
        let acrylic = Look::acrylic([0.0, 0.0, 0.0, 0.0]);
        assert!(acrylic.blur > lens.blur * 4.0);
        assert!(acrylic.blur >= 8.0 && acrylic.blur <= 32.0);
        assert_eq!(acrylic.blur, ACRYLIC_BLUR);
    }

    /// The live Glass blur is a light, uniform softening: well short of Acrylic
    /// frost, inside what the mip pyramid expresses cleanly, and the zoom is a
    /// small magnification rather than a reshape.
    #[test]
    fn liquid_blur_is_subtle_and_not_frost() {
        assert!(LIQUID_BLUR >= 1.0 && LIQUID_BLUR <= 4.0, "subtle sigma");
        assert!(LIQUID_BLUR * 4.0 < ACRYLIC_BLUR, "not frosting");
        assert!(LIQUID_ZOOM > 1.0 && LIQUID_ZOOM <= 1.1, "a little zoom");
    }
}
