//! Native glass spike: top-level glass window + DXGI capture feed.
//!
//! History: a transparent D3D11 *child* beneath the WebView presented
//! fine but never reached the screen (input worked, pixels didn't —
//! under flip, bitblt and GDI alike). The glass is now a top-level
//! window: borderless, click-through, never activating, hidden from
//! taskbar and Alt-Tab, kept pixel-aligned below the main panel.
//!
//! Step 3 feeds it live desktop pixels via DXGI Desktop Duplication
//! (no picker, no OS border — WGC's interop helpers aren't projected
//! in this windows version). All capture + render work runs on one
//! worker thread; the UI thread only moves/shows the window. The host
//! sends configs; the worker owns every D3D/D2D object.
//!
//! Refraction is enabled by default. Set `NEX_REFRACT_LAB=0` to force
//! the Acrylic fallback. Set `NEX_REFRACT_FORCE_DEVICE_LOSS=1` to refuse one
//! capture start and report the device as removed once, which exercises the
//! engine rebuild without a real TDR. Both are one-shot and log that they were
//! forced. Logs use the `[nex][refract]` prefix.

#![cfg(target_os = "windows")]

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::overlay::glass_ps;
use crate::overlay::host::UiCommand;
use tao::event_loop::EventLoopProxy;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DISPLACEMENTMAP_PROP_SCALE,
    D2D1_DISPLACEMENTMAP_PROP_X_CHANNEL_SELECT,
    D2D1_DISPLACEMENTMAP_PROP_Y_CHANNEL_SELECT,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT,
    D2D1_COLORMATRIX_PROP_COLOR_MATRIX, D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT,
    D2D1_PROPERTY_TYPE_MATRIX_5X4, D2D1_PROPERTY_TYPE_BOOL,
    D2D1_COMPOSITE_PROP_MODE,
    D2D1_CHANNEL_SELECTOR_G, D2D1_CHANNEL_SELECTOR_R,
    CLSID_D2D1DisplacementMap, CLSID_D2D1GaussianBlur, CLSID_D2D1ColorMatrix,
    CLSID_D2D1AlphaMask, CLSID_D2D1Composite, ID2D1Bitmap1,
    ID2D1Device, ID2D1DeviceContext, ID2D1Effect, ID2D1Factory, ID2D1Factory1, ID2D1Image,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_COMPOSITE_MODE_DESTINATION_IN, D2D1_COMPOSITE_MODE_SOURCE_OVER,
    D2D1_COMPOSITE_MODE_PLUS,
    D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_FLAG_DO_NOT_WAIT,
    D3D11_MAP_READ,
    ID3D11RenderTargetView, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
};
use windows_numerics::Vector2;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter,
    IDXGIDevice, IDXGIFactory, IDXGIFactory2, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, RegisterClassW,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SW_SHOWNA,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::Foundation::POINT;
use windows::{core::w, Win32::System::LibraryLoader::GetModuleHandleW};

/// Drive the window's capture affinity. `true` hides it from screenshots,
/// screen sharing and desktop duplication (`WDA_EXCLUDEFROMCAPTURE`), which
/// the native glass needs because its own feed would otherwise contain the
/// panel's previous frame; `false` puts the window back in every capture
/// (`WDA_NONE`) so opaque Black/White panels stay visible to the user's
/// screenshot tool, OBS and Discord. Returns whether the request landed.
pub(crate) fn set_capture_exclusion(hwnd: isize, exclude: bool) -> bool {
    let affinity = if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    match unsafe { SetWindowDisplayAffinity(HWND(hwnd as *mut _), affinity) } {
        Ok(()) => {
            // The bar's page goes through here too, so the line names the
            // window: "main window" for both made a strip that never got
            // excluded indistinguishable from the panel's (f317bcee).
            crate::logging::info(&format!(
                "[nex][refract] window {hwnd:x} {} capture",
                if exclude { "excluded from" } else { "visible to" }
            ));
            true
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "[nex][refract] capture affinity {:?} failed: {error:?}",
                affinity
            ));
            false
        }
    }
}

/// Refraction is on by default; an explicit zero keeps the Acrylic fallback.
pub fn enabled() -> bool {
    !glass_failed()
        && std::env::var("NEX_REFRACT_LAB")
            .map(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no"
                )
            })
            .unwrap_or(true)
}

/// Set once the worker decides the D2D engine is not coming back (repeated
/// build/rebuild failures). The host then renders the page opaque and parks
/// the glass layer; the worker keeps retrying behind the scenes. Process
/// lifetime: recovery for a poisoned device needs a restart, which is
/// exactly what a persistent failure means.
static GLASS_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn glass_failed() -> bool {
    GLASS_FAILED.load(std::sync::atomic::Ordering::Acquire)
}

fn mark_glass_failed() {
    GLASS_FAILED.store(true, std::sync::atomic::Ordering::Release);
}

/// Clear the latch once the worker presents a frame again. Capture and device
/// losses are usually transient (ACCESS_LOST, a fullscreen exclusive app), and
/// the worker recovers on its own; without this the panel stayed opaque for the
/// rest of the process even though glass was rendering. Returns true when the
/// fallback had been announced, so the host can re-engage the layer.
fn mark_glass_ok() -> bool {
    GLASS_FAILED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

/// Wide diffusion branch: the frost of the pane's interior, logical px.
///
/// It shipped at zero, so the pane's middle was the desktop itself, zoomed 3%:
/// a hole in the glass with a bent edge around it. Real glass frosts what is
/// behind it, and that frost is doing most of the legibility work - it removes
/// the high-frequency detail that text has to compete with - so a material with
/// no frost reads as a tinted sheet however good its rim is. It is deliberately
/// small: Apple's material is clear glass whose edge optics carry the look, and
/// a heavy frost is the cheap web recipe that turns glass into milk. 1.5 px is
/// just enough to keep the pane from looking like a cut-out hole; anything
/// above that starts erasing the desktop the glass is supposed to bend.
const BLUR_STDDEV: f32 = 1.2;
/// The rim's own blur. A bending edge is not razor sharp either: the whole
/// pane is seen through the same glass, so the rim gets a soft version of the
/// tight blur (true Gaussian passes, `OPTIMIZATION_QUALITY`) plus its share of
/// the wide frost.
const RIM_BLUR_STDDEV: f32 = 1.0;

/// How far outside the pane the reflected view samples, in logical px. The
/// capture carries `BLUR_PAD` of desktop on every side of the panel, so the rim
/// has real surroundings to reflect instead of a colour invented for it.
const REFLECT_SHIFT: f32 = 44.0;
/// Share of the band the reflected view reaches at the border. Grazing
/// incidence reflects most of the light a surface receives, but this pane also
/// has to be read through, so the reflection wraps the surroundings into the
/// rim without turning it into a mirror.
const REFLECT_MAX: f32 = 0.95;
/// How far the reflected vectors slide toward the corners. A body's reflection
/// travels around it, so the environment arrives from the sides at the ends of
/// an edge rather than only straight across it.
const REFLECT_WRAP: f32 = 0.35;
/// Share of the band the reflection lives in. The band is 33-56 px; a reference
/// pane's bright edge is a few px wide, so the read has to give up most of that
/// width. At 0.45 the reflection is gone by 15 px and the rest of the band is
/// pure transmission - a crisp rim instead of a haze of duplicated desktop.
const REFLECT_NARROW: f32 = 0.6;
/// Colour fringe per channel as a share of the shift.
///
/// Real glass does not bend every wavelength by the same amount, and the graph
/// already carries three displacement passes so the channels can sample three
/// slightly different positions. It was off while the shift was the only thing
/// being judged; at 2% it is a fringe you find on the rim rather than a rainbow
/// flare, and it is the difference between a warped screenshot and something
/// behind glass.
const ABERRATION: f32 = 0.05;
/// Backdrop vibrancy: the refracted image is lifted so it does not read as
/// greyed out behind the tint. Blurring pulls colours toward grey - that is what
/// averaging does - so the lift has to be applied *after* the blur, and it has
/// to be larger than it looks: 1.2 read as washed out once the frost was real,
/// because the frost itself removes the saturation the old value was picked
/// against. Clamped output keeps the lift from clipping channel tops.
const SATURATION: f32 = 1.32;
/// The shift the map can carry for a panel, logical px: the widest band that
/// panel can have. A cell holds `shift / range`, so a range fixed at 112 px
/// left most of the 255 levels unused and put 0.88 px between them - the slow
/// part of the bend then moved in visible steps, which read as a zigzag. Sized
/// to the band, a step is ~0.2 px on the 56 px panel and ~0.17 px on the dock.
fn lens_range(panel_w: u32, panel_h: u32, scale: f32) -> f32 {
    bezel_band(panel_w.min(panel_h) as f32 / scale.max(0.01)).max(1.0)
}

/// Lens range for the strip: the bezel band, clamped to the strip's height.
///
/// The panel's band is sized off `min(w, h)`, which on a 1920x30 strip is wider than
/// the strip itself - the lens would sample past the top of the desktop and show
/// whatever the mirror holds beyond the frame instead of the edge the bar hangs from.
/// The clamp is the strip's own height in the same units, so the bend never reaches
/// further than the surface it bends.
fn bar_lens_range(strip_w: u32, strip_h: u32, scale: f32) -> f32 {
    let band = lens_range(strip_w, strip_h, scale);
    band.min(strip_h as f32 / scale.max(0.01)).max(1.0)
}

/// Corner radius the strip rounds with.
///
/// The top edge is the screen edge: it has no corner to round, and rounding it would
/// show the desktop through the pane at the very place the reserve exists to cover.
/// Only the bottom rounds, and never more than half the strip or the silhouette
/// disappears into the band.
fn bar_corner_radius(strip_h: u32) -> f32 {
    CORNER_RADIUS.min(strip_h as f32 / 2.0)
}

/// `D2D1DisplacementMap` scale that turns the encoded share back into px: the
/// effect samples at `x + 0.4979 * scale * value`.
fn bend_scale(range: f32) -> f32 {
    range * 255.0 / 127.0
}
/// Show spring settling deadline. No frame-count-dependent animation.
/// One shot per show; nothing animates while hidden.
const SWELL_MS: f32 = 420.0;
/// Lens strength on the first presented frame of a show. The reveal lands
/// ~40ms after the show is armed, so a spring starting at flat would read
/// as the edge bend arriving late over an already-visible panel — the
/// error was noticeable while the strip was still ramping in. Starting
/// most of the way open keeps the settle, drops the wait.
const SWELL_START: f32 = 0.85;
/// Width of the rim band, logical px. The band is the curved surface: at 40 px
/// the bend was squeezed into the outer 12 px and read as a soft edge, not as
/// glass. A third of this panel's short side is 173 px, so 56 stays inside the
/// share the reference optics allow a small shape.
const BEZEL_MARGIN: f32 = 56.0;
/// The rim band a panel of this short side can carry. `BEZEL_MARGIN` on a tall
/// pane, less on a short one: the two bands must meet before the middle. On a
/// 60 px strip (the dock) an uncapped 56 px band is still 30 px deep at the mid
/// row, where `lens_profile`'s normal flips sign, so row 29 sampled one way and
/// row 30 the other and the backdrop read as sliced horizontally in half.
fn bezel_band(short_side: f32) -> f32 {
    BEZEL_MARGIN.min(short_side.max(0.0) * 0.35)
}

/// How much of the rim's reach survives where the outline turns a corner:
/// `1` along a straight side, `0.55` on the diagonal. A band far wider than an
/// 8 px corner cannot turn around it without bunching on the 45 degree
/// diagonal, which reads as a diamond instead of a circular reflection, so the
/// corner reaches less far. This scales the SHIFT, not the band: applied to the
/// band it finished the bend in 31 px in the corners against 56 px on the
/// sides, which read as a rim that changes depth.
fn corner_taper(nx: f32, ny: f32) -> f32 {
    let diagonal = (4.0 * (nx * ny).abs()).clamp(0.0, 1.0);
    // Eased at both ends, so the band's width has no kink where the taper
    // starts on a straight side or where it bottoms out on the diagonal: the
    // corner reads as one continuous turn instead of an arc with a seam.
    let eased = diagonal * diagonal * (3.0 - 2.0 * diagonal);
    1.0 - 0.45 * eased
}

/// Thickness of the rim relative to its width (`T = B * RIM_THICKNESS`). What
/// sets how far the rim reads the backdrop: Snell over this thickness.
const RIM_THICKNESS: f32 = 2.4;
/// Fan of the read along the rim at the border, as a share of the band. The
/// radial read pulls the backdrop out of (or in from) the pane, which on its own
/// is a column stretched along that one direction; the fan slides the sampled
/// point along the border as well, so the band reads as a sweep of the scene.
/// It slides AWAY from the edge's midpoint, so both halves of an edge pull
/// toward their own corner and the corner gathers the two. A single tangent
/// direction made the top edge travel one way and the bottom the other, which
/// read as a spin. Strongest at the border, gone by the band's end. 0 is the
/// plain radial read.
const RIM_SWIRL: f32 = 0.60;
/// Which side of the edge the band reads. `true` reads the desktop BEYOND the
/// pane, so the rim shows the surroundings wrapped around the curve. `false`
/// reads the pane's own backdrop, pulled from just inside and stretched toward
/// the edge, so the rim never borrows what sits beside the pane.
const SAMPLE_OUTWARD: bool = false;
/// Reach of that inward pull at the border, as a share of the band. The mapping
/// has to stay monotone or the band becomes a mirror of the middle; with the
/// `(1 - t)^3` profile below the sampled depth is `d + pull * (1 - t)^3`, whose
/// slope is `1 - 3 * pull / band`, so anything above a third of the band folds.
/// A third of the band is more than the profile can carry: at exactly a third
/// the outermost pixels stop advancing altogether, so the rest is left as
/// headroom and the edge keeps a slight compression instead of a flat row.
const RIM_PULL: f32 = 0.33;
/// Exponent of the pull's falloff. It is what decides the join with the flat
/// middle: the local stretch is `1 - n * pull / band * (1 - t)^(n - 1)`, so at
/// the band's end the stretch reaches 1 with a slope of 0 only for `n >= 3`.
/// At `n = 2` the magnification is still changing at that boundary, which is
/// the straight ramp the eye picks up.
const RIM_FALLOFF: i32 = 3;

/// Wobble of the pulled read, as a share of the pull. Glass poured onto a
/// surface is never geometrically perfect, and a perfectly uniform bend reads as
/// a filter rather than an object: this ripples it slowly along the rim so the
/// band is a liquid edge instead of a machined one. Slow on purpose - the
/// wavelengths are 300-1000 px, several times the band, so the ripple curves the
/// read instead of chopping it, and the read stays monotone across the band.
const RIM_TURBULENCE: f32 = 0.22;
/// How much of that wobble travels ALONG the border rather than across it, as a
/// share of the band. This is the part that makes straight lines behind the rim
/// curl as they pass it.
const RIM_TURBULENCE_TANGENT: f32 = 0.14;

/// A slow, smooth wobble, evaluated as a pure function of position so a resize
/// rebuilds the identical map. Three sines at incommensurate wavelengths, summed
/// in the usual 0.55/0.3/0.15 weights: no visible period, no table to allocate.
///
/// Evaluated on absolute distances from the pane's centre, so the field is
/// symmetric across its two mid-axes. The bend has always been mirror-symmetric
/// around the shape, and an asymmetric ripple would slide one half of an edge up
/// while its mirror slid the other way - a spin, which is exactly what the fan
/// exists to avoid. Symmetric noise reads as an irregular surface, not a twist.
fn rim_turbulence(dx: f32, dy: f32) -> f32 {
    let (dx, dy) = (dx.abs(), dy.abs());
    let a = (dx * 0.0125 + dy * 0.0091).sin();
    let b = (dx * 0.0063 - dy * 0.0147 + 1.7).sin();
    let c = (dx * 0.0211 + dy * 0.0043 + 4.1).sin();
    (a * 0.55 + b * 0.30 + c * 0.15).clamp(-1.0, 1.0)
}
/// Magnification of the pane's middle. The interior used to be a 1:1 window -
/// a hole in the glass. A few percent makes the pane a lens over its own
/// backdrop. It is applied as a source-space scale (`zoom_source`), not in the
/// displacement map: the map is what the show swell animates, and the zoom
/// must hold still while the rim settles.
const MIDDLE_ZOOM: f32 = 1.03;

/// Share of the crop trimmed from each side to make `MIDDLE_ZOOM`: the read is
/// inset so the remaining span is `1 / MIDDLE_ZOOM` of the crop, and everything
/// it reads is still inside the pane.
fn zoom_inset() -> f32 {
    0.5 * (1.0 - 1.0 / MIDDLE_ZOOM)
}
/// Refractive index of the pane. Constant, as in the reference optics.
const IOR: f32 = 2.4;
/// Device-pixel growth for the main window's native region. The page's
/// own clip-path is antialiased; letting the region sit a pixel outside
/// it keeps GDI's hard polygon edge from shaving that antialiasing off.
/// GDI regions are integer-rounded and hard-edged, so a 1 px growth is
/// not enough: a vertex can round inward by up to 0.5 px and the chord
/// between samples sags below the true arc, letting the hard edge cut the
/// page's semi-transparent AA ramp -> pixels poking out at the corners.
/// 2 px leaves the region clear of the ~1 px AA band even after worst-case
/// integer rounding while avoiding the black line artifact that 3 px causes.
pub(crate) const CORNER_RADIUS: f32 = 16.0;

/// The corner is a CIRCULAR arc of the radius, not a superellipse.
///
/// A squircle is the nicer shape on a tall pane, and this one used to be a
/// superellipse stretched by 1.843x so its diagonal bite matched a circle's.
/// The stretch is what broke the short panel: the corner then reaches 29.5 px
/// along each side, and a collapsed 60 px bar has only 30 px to give, so the
/// shape had 0.5 px of straight side left. Both short sides were one long
/// shallow curve, every edge pixel sat inside an anti-aliasing ramp, and the bar
/// read as bulged by a pixel with stepped edges - the symptoms of "the corner
/// radius is too big", when the corner was in fact twice the size asked for.
///
/// A circle of the radius asked for leaves 14 px of straight side on that bar
/// and lines up with the glass this follows: its shape distance is a circle of
/// the radius, `l - r`, with no stretch.
fn corner_extent(radius: f32) -> f32 {
    radius
}
/// Statistics downsample size: enough for the 4x4 tint grid and a stable
/// luminance average, small enough that the readback is noise.
const SAMPLE_W: u32 = 16;
const SAMPLE_H: u32 = 16;
/// Material follows the backdrop, like Apple's vibrancy: a bright scene
/// gets a light surface with dark text, a dark scene the reverse, so
/// the text colour never fights what is behind the glass. Alpha is the
/// wash at the material's own extreme; hysteresis (plus the dwell below)
/// stops flapping when the backdrop sits near the switch.
const TINT_MIN_ALPHA: f32 = 0.03;
const TINT_MAX_ALPHA: f32 = 0.12;
const MATERIAL_SWITCH: f32 = 0.55;
const MATERIAL_HYSTERESIS: f32 = 0.18;
/// The palette goes light - dark text - only where the backdrop, over the area
/// the text actually sits on, is bright enough for dark text to win. The old rule
/// was `p10 >= LIGHT_PANEL_MIN`: the *darkest tenth*. On any backdrop with some
/// dark in it that is a trap - a bright wallpaper with a taskbar, a window edge or
/// a shadow in the panel kept the dark palette, so white text sat on a bright
/// panel at ~1.0-1.6:1 (CIQ-322). The decision now compares the two palettes by
/// their *worst case* over a tile grid, which is the question the reader asks:
/// is the text legible everywhere it is drawn, not is there anywhere dark.
const PALETTE_TILES: usize = 4;
/// How much better, in ratio terms, the other palette's worst case must be before
/// the panel flips. A ratio and not a difference: the two scores climb steeply
/// through the middle (about 37 contrast units per unit of luma there), so an
/// additive margin of 0.15 collapsed the rest band to ~0.01 of luma and the
/// palette would have chased any small backdrop change. 1.20 keeps a band roughly
/// as wide as the old `LIGHT_PANEL_MIN`/`EXIT` pair, and it reads as what it is:
/// only move the palette when the current one is measurably worse.
const PALETTE_MARGIN: f32 = 1.20;
/// Body text tokens, encoded sRGB luma of `#ededed` and `#171717` in `style.css`.
/// The worst-case score needs the colour that will actually be drawn, and the page
/// pushes those tokens toward pure black/white by `--glass-ink`.
const TEXT_LUMA_DARK: f32 = 237.0 / 255.0;
const TEXT_LUMA_LIGHT: f32 = 23.0 / 255.0;
/// The backdrop must disagree with the palette for this long before it
/// flips. Frames only arrive when the desktop changes, so a frame count
/// cannot express this.
const PALETTE_DWELL: Duration = Duration::from_millis(300);
/// Minimum time between two flips, so a moving scene cannot walk the
/// palette back and forth.
const PALETTE_COOLDOWN: Duration = Duration::from_millis(500);
const TINT_DARK: (f32, f32, f32) = (12.0 / 255.0, 14.0 / 255.0, 20.0 / 255.0);
const TINT_LIGHT: (f32, f32, f32) = (255.0 / 255.0, 255.0 / 255.0, 255.0 / 255.0);
/// Composited glass luma where white and black text have equal contrast
/// (the WCAG crossover, ~0.46 in encoded sRGB). The ink ramp peaks here;
/// the palette itself is decided by `LIGHT_PANEL_MIN`, which is well away
/// from it so the page never sits at the crossover.
const PALETTE_BALANCE: f32 = 0.46;
/// Distance from the balance where adaptive ink reaches full strength.
/// Wide enough to keep the small subtitle tokens legible across the whole
/// mid-tone band, not just at the crossover. Outside it the base palette
/// clears 4.5:1 on its own.
const INK_SPAN: f32 = 0.30;
/// Minimum gap between ink updates. The ramp is quantized to 5% steps,
/// so this only skips sub-perceptual churn on fast-moving backdrops.
const INK_RATE_MS: u64 = 150;
/// Per-frame exponential smoothing on backdrop luminance (~150ms at
/// 60fps) so a scene cut eases the tint instead of snapping it.
const LUMA_EMA: f32 = 0.10;
/// Extra desktop pixels around the panel keep the blur kernel away from the
/// capture boundary and give the rim somewhere to read from. The rim samples
/// up to one band *outside* the pane - that is what wraps the surrounding
/// desktop around the curve instead of copying the pane's own middle, which
/// read as a mirror - so the crop has to carry that much desktop past the
/// edge. 58 covers the blur's 26 px reach too. The panel must sit this far
/// inside the monitor or the crop clamps; a clamped crop is copied at its true
/// offset and the off-screen remainder stays cleared.
const BLUR_PAD: u32 = BEZEL_MARGIN as u32 + 2;

/// Room outside the panel for the contact shadow. A pane can only cast one
/// if the surface it is drawn on reaches past its own edges, so the glass
/// window, its backbuffer and the visual all carry this margin; the material
/// still starts at `(SHADOW_MARGIN, SHADOW_MARGIN)` so the panel stays
/// aligned with the page's client area. Covers the spread lobe's 3 sigma.
const SHADOW_MARGIN: u32 = 44;

/// Per-surface effect geometry.
///
/// The renderer's pads are panel-shaped: `SHADOW_MARGIN` 44 and `BLUR_PAD` 58
/// were tuned for a ~417 px panel. A 30 px strip built with those numbers carries
/// a ~44 px shadow band lying over the app below it, and a ~58 px source pad that
/// shifts its crop down into whatever window is behind the bar - the "glass takes
/// part of the app" the owner saw. Carrying the pads per surface is what lets the
/// bar scale the same effect down to its own height without the panel changing.
///
/// `shadow` and `blur_pad` are kept **equal** for a thin surface so the crop and
/// the window margin agree; the offset came from the two disagreeing (44 window
/// vs 58 source), and at the screen's top edge there is no padding above to
/// absorb it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geom {
    /// Window/shadow growth around the surface, in device pixels.
    shadow: u32,
    /// Desktop padding around the surface in the effect source, in device pixels.
    blur_pad: u32,
}

impl Geom {
    /// The panel's geometry: exactly the constants the material was tuned on.
    fn panel() -> Self {
        Self {
            shadow: SHADOW_MARGIN,
            blur_pad: BLUR_PAD,
        }
    }

    /// A thin strip's geometry: pad proportional to its height, shadow equal to
    /// the pad so the crop and the window margin land on the same line, and both
    /// small enough that the window does not reach past the strip into the app.
    fn bar(strip_h: u32) -> Self {
        let pad = (strip_h / 3).clamp(4, 16);
        Self {
            shadow: pad,
            blur_pad: pad,
        }
    }
}
/// Contact shadow: a tight band under the edge plus a wide, faint spread.
/// Two Gaussian lobes, physical px, symmetric on all four sides — the pane
/// has no light direction. One smoothstep lobe cannot be tight and soft at
/// once, and it ended on a visible ring: its slope is not zero where its
/// alpha is.
const SHADOW_CONTACT_ALPHA: f32 = 0.16;
const SHADOW_CONTACT_SIGMA: f32 = 3.5;
const SHADOW_SPREAD_ALPHA: f32 = 0.06;
const SHADOW_SPREAD_SIGMA: f32 = 10.0;

/// Render cap when the display's refresh is unknown: one 60 Hz frame.
const MIN_FRAME_MS: u128 = 16;

/// Present cap for the panel's display: one desktop frame at the display's
/// own rate, so a 120/144/165 Hz panel is not throttled to 60. Clamped on
/// both ends — never faster than 240 Hz, never slower than the 60 Hz
/// default — so a bad or absent refresh reading cannot spin the loop.
fn display_frame_cap_ms(refresh_hz: u32) -> u64 {
    if refresh_hz < 30 {
        return MIN_FRAME_MS as u64;
    }
    (1000 / refresh_hz as u64).clamp(4, MIN_FRAME_MS as u64)
}

/// Refresh rate of the monitor the panel is on, in Hz. `0` when unknown
/// (no monitor, no mode, or a driver that reports nonsense) — the caller
/// then keeps the 60 Hz cap.
fn monitor_refresh_hz(hwnd: HWND) -> u32 {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, DEVMODEW, ENUM_CURRENT_SETTINGS,
        MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    };
    let monitor = unsafe { MonitorFromWindow(hwnd.0, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return 0;
    }
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut _) } == 0 {
        return 0;
    }
    let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if unsafe { EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) } == 0
    {
        return 0;
    }
    mode.dmDisplayFrequency
}

/// How recently the desktop must have handed us a frame for the backdrop
/// to count as moving. Comfortably longer than a 30fps frame interval,
/// short enough that a show over a paused player still animates the swell
/// off the held mirror.
const DESKTOP_RECENT_MS: u64 = 60;

/// Frames, and wall-clock span, that must present cleanly before the glass is
/// re-engaged after a capture loss.
///
/// One frame used to be enough. That is how the panel ended up see-through: the
/// page was returned to its transparent styling the moment a single frame landed,
/// the capture died again, and nothing was behind the text (CIQ-323). Eight frames
/// over two seconds is roughly the shortest run that cannot be a single lucky wake
/// after an ACCESS_LOST storm.
const RECOVERY_FRAMES: u32 = 8;
const RECOVERY_STABLE_MS: u64 = 2000;

/// Sleep after the Nth consecutive capture-start failure.
///
/// Was a flat 500 ms with a log line per attempt, so a four-minute refusal wrote
/// 240 warnings and re-tried a locked output eight times more often than it needed
/// to (CIQ-323).
fn capture_retry_backoff_ms(consecutive: u32) -> u64 {
    const BASE_MS: u64 = 500;
    const MAX_MS: u64 = 5000;
    let doublings = consecutive.saturating_sub(1).min(4);
    (BASE_MS << doublings).min(MAX_MS)
}

/// Has capture been stable long enough to put the glass back?
fn recovery_complete(frames: u32, since: Option<Instant>, now: Instant) -> bool {
    frames >= RECOVERY_FRAMES
        && since.is_some_and(|start| now.duration_since(start) >= Duration::from_millis(RECOVERY_STABLE_MS))
}

/// How long a capture outage may run before the panel is switched to the opaque
/// fallback, whatever the attempt count.
///
/// The latch used to be six attempts. That was about three seconds while retries
/// were a flat 500 ms, but with the backoff above six attempts is 12.5 s - so
/// counting attempts would have made the see-through window four times wider than
/// the thing this change exists to fix. Time is the property that matters: give up
/// on the material after this long, and keep retrying in the background.
const CAPTURE_FALLBACK_MS: u64 = 1500;

/// Grace before the opaque fallback engages while the panel is hidden.
///
/// A Nex launch loses capture about a second in - `acquire failed: keyed mutex was
/// abandoned`, then `DuplicateOutput` refused while the output settles, right after
/// the WebView surface is set. Latching at 1.5 s there meant the first show always
/// arrived opaque and only then recovered, so the panel looked broken for the two
/// seconds it takes to prove a capture stable again. While the panel is hidden there
/// is no glass on screen to be see-through, so the latch protects nothing yet and
/// can wait.
const HIDDEN_CAPTURE_FALLBACK_MS: u64 = 4000;

/// Retry interval while the panel is hidden and the outage is fresh. A denial this
/// early is transient by nature, and backing off to two seconds is what stretched
/// the blip past the moment the panel was opened.
const HIDDEN_FAST_RETRY_MS: u64 = 250;

/// How long the fast hidden retries last. Past this the normal backoff resumes, so
/// a hidden panel cannot hammer a genuinely locked output for minutes on end.
const HIDDEN_FAST_RETRY_WINDOW_MS: u64 = 5000;

/// Shortest gap between two engine rebuilds.
///
/// A device that was removed keeps reporting itself removed until a new one is
/// built, so without this a dead GPU would be rebuilt on every retry - four times
/// a second while hidden, each costing the whole geometry pass. That turns a
/// recoverable fault into a busy loop that makes it worse.
const ENGINE_REBUILD_COOLDOWN_MS: u64 = 2000;

/// May the engine be thrown away and built again yet?
///
/// Never rebuilt before means yes: the first fault of a session should recover at
/// once, not wait out a cooldown that has nothing to measure yet.
fn rebuild_allowed(last_rebuild: Option<Instant>, now: Instant) -> bool {
    match last_rebuild {
        None => true,
        Some(last) => now.duration_since(last) >= Duration::from_millis(ENGINE_REBUILD_COOLDOWN_MS),
    }
}

/// Should the opaque fallback engage yet?
///
/// `hidden` means the panel is not on screen: then the only rule is the longer
/// grace, because latching now cannot prevent anything being seen and does make the
/// next show opaque.
fn fallback_due(failures: u32, since_first: Option<Instant>, now: Instant, hidden: bool) -> bool {
    let Some(start) = since_first else {
        return false;
    };
    let elapsed = now.duration_since(start);
    if hidden {
        return elapsed >= Duration::from_millis(HIDDEN_CAPTURE_FALLBACK_MS);
    }
    failures >= 3 || elapsed >= Duration::from_millis(CAPTURE_FALLBACK_MS)
}

/// Sleep after the Nth consecutive capture-start failure, in this phase.
///
/// Hidden and fresh: retry fast, because the next show should not wait out a
/// backoff. Hidden but long: resume the backoff so a dead output is not hammered.
/// Visible: always the backoff - that is the storm CIQ-323 measured.
fn capture_retry_delay_ms(consecutive: u32, hidden: bool, down_for: Duration) -> u64 {
    let backoff = capture_retry_backoff_ms(consecutive);
    if hidden && down_for < Duration::from_millis(HIDDEN_FAST_RETRY_WINDOW_MS) {
        backoff.min(HIDDEN_FAST_RETRY_MS)
    } else {
        backoff
    }
}

/// How long the show's refresh pass waits for a newer desktop frame while
/// the desktop is animating. One 120 Hz frame; see `refresh_wait_ms`.
const SHOW_REFRESH_WAIT_MS: u32 = 8;

/// While hidden, poll the desktop at most this often to keep the backdrop
/// material current. The palette the page opens with comes from this, so
/// a slow poll is enough, and presenting is skipped.
const HIDDEN_POLL_MS: u64 = 500;

/// What the renderer draws on the glass layer.
///
/// Both variants go through the same capture, the same frost pyramid and the
/// same `rounded_mask`, so the silhouette — and therefore the corners — cannot
/// drift between them. Only the look constants differ (CIQ-294).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelMaterial {
    /// Live refraction: bend, dispersion, rim light.
    #[default]
    Lens,
    /// Frosted shift of the backdrop, no lens.
    Acrylic,
    /// Solid: the strip's own colour, painted by the pane.
    ///
    /// The opaque panel modes were the page's job, and the page cannot be relied
    /// on: WebView2 hides its child HWND on its own schedule, so a strip that
    /// asked the page to paint came back a transparent hole. The pane always
    /// presents, so opaque modes are a material now - see [`glass_ps::Look::solid`].
    Opaque,
}

/// Acrylic tint is not the lens tint. The lens stays subtle because the bend
/// and rim carry the edge; with those gone the sheet needs real tint under the
/// text, so the wash is lifted and then scaled by the material's own alpha.
const ACRYLIC_WASH_LIFT: f32 = 0.10;
const ACRYLIC_WASH_GAIN: f32 = 2.6;

/// Host -> worker config. `main_sys == 0` / `None` means unchanged.
struct GlassConfig {
    visible: Option<bool>,
    main_sys: isize,
    max_wh: Option<(u32, u32)>,
    /// Requested panel size (physical px). The worker renders this
    /// instead of polling the window rect, so content tracks the region
    /// on the same tick — no frame of stale rows on growth.
    panel_wh: Option<(u32, u32)>,
    /// Text theme. Seeds the material before the first frame (a light
    /// theme opens on a light surface); every frame then re-decides
    /// from the backdrop.
    theme_dark: Option<bool>,
    scale: Option<f64>,
    /// The panel is on screen now (the cloak lifted). The show's settle is
    /// armed from here, not from `visible`: the page still had to paint
    /// when the show was prepared, and running the spring through that
    /// wait left only its tail visible.
    revealed: bool,
    /// Material to draw. `None` leaves the current one alone, so a per-show
    /// config that only carries `visible` cannot reset the theme.
    material: Option<PanelMaterial>,
}

/// Host-facing handle. All methods are UI-thread window ops plus a
/// config send; every D3D/D2D object lives on the worker.
pub struct GlassLayer {
    window: GlassWindow,
    tx: Sender<GlassConfig>,
    ready: Arc<AtomicBool>,
    main_sys: isize,
    visible: std::cell::Cell<bool>,
    /// The cloak is currently lifted. Reveals are idempotent (one per show)
    /// and re-armed by `set_visible(false)`.
    revealed: std::cell::Cell<bool>,
}

struct GlassWindow {
    hwnd: HWND,
    /// Physical HWND size. The glass lives at max-panel size permanently;
    /// the composition visual transform + backbuffer alpha mask track the
    /// panel, so DWM and the swapchain never see a resize in steady state
    /// (no flash, no lag).
    hwnd_size: std::cell::Cell<(u32, u32)>,
    /// Last panel size/scale applied to the main window's native region.
    last_region: std::cell::Cell<Option<(u32, u32, u64)>>,
    /// Size of the last frame the renderer presented. The reveal waits for
    /// this to match `last_region`: a frame for the previous panel size
    /// leaves the rows the page just grew into holding older pixels.
    last_frame: std::cell::Cell<Option<(u32, u32)>>,
    /// Silhouette currently written to the main window. Guards against a
    /// full GDI region rebuild on every presented frame.
    region: std::cell::Cell<Option<(u32, u32, u64)>>,
}

impl GlassLayer {
    /// Create the glass top-level window + worker. `None` when explicitly
    /// disabled or on any failure (warn-logged, caller falls back to
    /// Acrylic). Starts hidden; the host shows it with the panel.
    pub fn create_for_window(
        main_sys: isize,
        max_w_px: u32,
        max_h_px: u32,
        proxy: EventLoopProxy<UiCommand>,
    ) -> Option<GlassLayer> {
        if !enabled() {
            crate::logging::info("[nex][refract] disabled by environment — acrylic path");
            return None;
        }
        match GlassWindow::create(main_sys, max_w_px, max_h_px) {
            Ok(window) => {
                // The main window's own DWM backdrop would blur our live
                // pixels along with the desktop (that's the acrylic wash
                // hiding the glass). Hand the background to the glass;
                // Acrylic stays as-is when this call fails or glass dies.
                disable_main_backdrop(main_sys);
                let (tx, rx) = channel();
                let ready = Arc::new(AtomicBool::new(false));
                let worker_ready = Arc::clone(&ready);
                // HWND is a raw pointer (not Send): move it as isize and
                // rebuild it on the worker.
                let hwnd_sys = window.hwnd().0 as isize;
                match std::thread::Builder::new()
                    .name("glass-capture".into())
                    .spawn(move || {
                        worker_main(hwnd_sys, main_sys, rx, proxy, worker_ready, (max_w_px, max_h_px))
                    })
                {
                    Ok(_) => {
                        crate::logging::info("[nex][refract] capture worker spawned");
                        Some(GlassLayer {
                            window,
                            tx,
                            ready,
                            main_sys,
                            visible: std::cell::Cell::new(false),
                            revealed: std::cell::Cell::new(false),
                        })
                    }
                    Err(error) => {
                        crate::logging::warn(&format!(
                            "[nex][refract] disabled, acrylic fallback: worker spawn failed: {error}"
                        ));
                        None
                    }
                }
            }
            Err(error) => {
                crate::logging::warn(&format!("[nex][refract] disabled, acrylic fallback: {error}"));
                None
            }
        }
    }

    /// Align to the main window and mark visible. Called on show/resize.
    /// Position/region only — never touches worker visibility: that is
    /// owned by set_visible(), otherwise every resize would resurrect a
    /// parked glass layer (visible square edges behind opaque panels).
    ///
    /// HWND stays at max-panel size; the rounded silhouette is carried in
    /// the composition backbuffer alpha, so a resize is one content rebuild
    /// — no SetWindowPos, no swapchain resize, nothing to lag a frame.
    pub fn sync_to_main(
        &self,
        main_sys: isize,
        scale: f64,
        logical_w: f64,
        logical_h: f64,
        max_w_px: u32,
        max_h_px: u32,
    ) {
        // Requested size, not main_rect: tao applies set_inner_size
        // async, so reading the window back yields the stale rect.
        let (w, h) = (physical_px(logical_w, scale), physical_px(logical_h, scale));
        self.window.ensure_window_max(main_sys, max_w_px, max_h_px);
        self.window.last_region.set(Some((w, h, scale.to_bits())));
        if self.visible.get() {
            // Grow the region with the window. Deferring until the renderer
            // acks reads as growth lagging a frame behind typing, which is
            // worse than the rare band of not-yet-painted glass: the wake is
            // immediate and the resize pass re-presents from the mirror
            // before the next composition in practice.
            self.apply_region(w, h, scale);
        }
        let _ = self.tx.send(GlassConfig {
            visible: None,
            main_sys,
            max_wh: Some((max_w_px, max_h_px)),
            panel_wh: Some((w, h)),
            theme_dark: None,
            scale: Some(scale),
            revealed: false,
            material: None,
        });
    }

    /// Show/hide with the panel. Cloaking remains immediate so launch and
    /// focus restoration never wait for a visual effect. Revealing does not:
    /// the cloak lifts only once the renderer has presented a frame at the
    /// panel's current size, so the first thing seen is this backdrop.
    pub fn set_visible(&self, show: bool) {
        let was_visible = self.visible.replace(show);
        if show {
            if let Some((w, h, bits)) = self.window.last_region.get() {
                self.apply_region(w, h, f64::from_bits(bits));
            }
        } else if was_visible {
            unsafe { windows_sys::Win32::Graphics::Gdi::SetWindowRgn(self.main_sys as _, std::ptr::null_mut(), 1); }
            self.window.region.set(None);
        }
        if !show {
            self.revealed.set(false);
            // A frame from the last session is not a frame for this show:
            // forgetting its size forces the reveal to wait for a present
            // made after the panel came back.
            self.window.last_frame.set(None);
            self.window.show(false);
        }
        let _ = self.tx.send(GlassConfig {
            visible: Some(show),
            main_sys: 0,
            max_wh: None,
            panel_wh: None,
            theme_dark: None,
            scale: None,
            revealed: false,
            material: None,
        });
    }

    /// Tell the renderer a show is coming without revealing the window:
    /// the panel is only revealed on its first paint, and by then the
    /// worker has re-presented the held mirror, so the uncloak carries
    /// current pixels instead of the last session's.
    pub fn prepare_show(&self) {
        if let Some((w, h, bits)) = self.window.last_region.get() {
            self.apply_region(w, h, f64::from_bits(bits));
        }
        let _ = self.tx.send(GlassConfig {
            visible: Some(true),
            main_sys: 0,
            max_wh: None,
            panel_wh: None,
            theme_dark: None,
            scale: None,
            revealed: false,
            material: None,
        });
    }

    /// Text theme. Seeds the material (light surface + dark text, or
    /// the reverse) until a captured frame can decide from the backdrop
    /// itself. Sent on create and on every show.
    pub fn set_theme(&self, dark: bool) {
        let _ = self.tx.send(GlassConfig {
            visible: None,
            main_sys: 0,
            max_wh: None,
            panel_wh: None,
            theme_dark: Some(dark),
            scale: None,
            revealed: false,
            material: None,
        });
    }

    /// Which material to draw: the lens (glass) or the flat frosted sheet
    /// (acrylic). Only the look constants change — the capture, the frost
    /// pyramid and the silhouette mask are shared, so switching cannot move
    /// the corners and cannot touch a pixel of the glass look.
    pub fn set_material(&self, material: PanelMaterial) {
        let _ = self.tx.send(GlassConfig {
            visible: None,
            main_sys: 0,
            max_wh: None,
            panel_wh: None,
            theme_dark: None,
            scale: None,
            revealed: false,
            material: Some(material),
        });
    }


    /// Write the rounded silhouette to the main window, unless that exact
    /// size/scale is already applied (a repeated sync must not rebuild the
    /// GDI region).
    fn apply_region(&self, w: u32, h: u32, scale: f64) {
        let key = (w, h, scale.to_bits());
        if self.window.region.get() == Some(key) {
            return;
        }
        apply_panel_region(self.main_sys, w, h);
        apply_glass_region(self.window.hwnd.0 as isize, w, h);
        self.window.region.set(Some(key));
    }

    /// Record that the renderer presented a frame at `w`x`h`.
    pub fn note_frame(&self, w: u32, h: u32) {
        self.window.last_frame.set(Some((w, h)));
    }

    /// Whether the last renderer frame matches the panel's latest region.
    /// Used to keep the host cloaked until both native pixels and the page's
    /// transparent surface are ready for the same size.
    pub fn has_current_frame(&self) -> bool {
        self.ready.load(Ordering::Acquire)
            && matches!(
                self.window.last_region.get(),
                Some((w, h, _)) if self.window.last_frame.get() == Some((w, h))
            )
    }

    /// Lift the cloak once a frame for the panel's *current* size has been
    /// presented. A frame for the previous size leaves the rows the page
    /// just grew into holding older pixels, so this waits for the resize
    /// pass's own ack instead. Returns true only on the call that reveals;
    /// `set_visible(false)` re-arms it.
    pub fn reveal(&self) -> bool {
        if self.revealed.get() || !self.ready.load(Ordering::Acquire) {
            return false;
        }
        match self.window.last_region.get() {
            Some((w, h, bits)) if self.window.last_frame.get() == Some((w, h)) => {
                self.apply_region(w, h, f64::from_bits(bits));
                self.revealed.set(true);
                self.window.show(true);
                // The panel is on screen: the settle starts here, so the
                // spring the user sees is the whole animation rather than
                // whatever is left of it after the page finished painting.
                let _ = self.tx.send(GlassConfig {
                    visible: None,
                    main_sys: 0,
                    max_wh: None,
                    panel_wh: None,
                    theme_dark: None,
                    scale: None,
                    revealed: true,
                    material: None,
                });
                crate::logging::info(&format!("[nex][refract] glass revealed {w}x{h}"));
                true
            }
            // A frame for another size: the resize pass acks again.
            _ => false,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}

/// Hand the background to the glass: the main window's DWM backdrop
/// would otherwise blur our live pixels into the acrylic wash.
fn disable_main_backdrop(main_sys: isize) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
    };
    let backdrop = DWMSBT_NONE;
    let hr = unsafe {
        DwmSetWindowAttribute(
            main_sys as *mut std::ffi::c_void,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            &backdrop as *const _ as *const std::ffi::c_void,
            std::mem::size_of_val(&backdrop) as u32,
        )
    };
    if hr == 0 {
        crate::logging::info("[nex][refract] main DWM backdrop off (glass owns the background)");
    } else {
        crate::logging::warn(&format!(
            "[nex][refract] backdrop off failed: HRESULT {hr} (glass will wash out)"
        ));
        return;
    }
    // Read back ground truth: the set above can silently not stick.
    let mut back: i32 = -1;
    let read_hr = unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            main_sys as *mut std::ffi::c_void,
            windows_sys::Win32::Graphics::Dwm::DWMWA_SYSTEMBACKDROP_TYPE as u32,
            &mut back as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of_val(&back) as u32,
        )
    };
    // NONE=1, TRANSIENTWINDOW=3. Anything but 1 means the wash is still on.
    crate::logging::info(&format!(
        "[nex][refract] backdrop readback={back} (want 1=NONE, 3=TRANSIENT; get/rc={read_hr})"
    ));
}

/// Composition-level visibility. A cloaked window keeps its swapchain
/// image while staying out of the composition, which is what makes an
/// instant reveal possible.
fn set_glass_cloaked(hwnd: HWND, cloak: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    let value: i32 = if cloak { 1 } else { 0 };
    let hr = unsafe {
        DwmSetWindowAttribute(
            hwnd.0 as *mut std::ffi::c_void,
            DWMWA_CLOAK as u32,
            &value as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
    if hr < 0 {
        crate::logging::warn(&format!(
            "[nex][refract] glass cloak={cloak} failed: HRESULT {hr}"
        ));
    }
}

impl GlassWindow {
    /// Max-panel HWND, top-left aligned to the main window. The visible
    /// shape is the backbuffer alpha mask (per panel resize); the window
    /// and swapchain buffers stay max-size so neither ever resizes.
    fn create(main_sys: isize, max_w_px: u32, max_h_px: u32) -> Result<GlassWindow, String> {
        let instance: HMODULE = unsafe { GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e:?}"))? };
        let class = w!("NexGlassLayer");
        let wndclass = WNDCLASSW {
            style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
            lpfnWndProc: Some(glass_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance.into(),
            hIcon: windows::Win32::UI::WindowsAndMessaging::HICON(std::ptr::null_mut()),
            hCursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR(std::ptr::null_mut()),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
            lpszMenuName: windows::core::PCWSTR::null(),
            lpszClassName: class,
        };
        let atom = unsafe { RegisterClassW(&wndclass) };
        if atom == 0 {
            crate::logging::info(&format!(
                "[nex][refract] RegisterClassW returned 0, continuing (last error {})",
                last_error_code()
            ));
        }

        let (x, y) = main_origin(main_sys).unwrap_or((0, 0));
        // Grown by the shadow margin on every side and anchored so the panel
        // box still lands on the main window's client origin.
        let (x, y) = (x - SHADOW_MARGIN as i32, y - SHADOW_MARGIN as i32);
        let (width, height) = (
            max_w_px + SHADOW_MARGIN * 2,
            max_h_px + SHADOW_MARGIN * 2,
        );

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOREDIRECTIONBITMAP,
                class,
                w!("NexGlass"),
                WS_POPUP,
                x,
                y,
                width as i32,
                height as i32,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| format!("CreateWindowExW glass failed: {e:?} (last error {})", last_error_code()))?
        };
        // Self-exclusion only: without it we'd capture our own panel into a
        // feedback mirror. The main window's affinity is the host's call
        // (`set_capture_exclusion`) and follows the panel material, because
        // opaque Black/White panels have nothing to feed back and must stay
        // visible to screenshots and screen sharing.
        match unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } {
            Ok(()) => crate::logging::info("[nex][refract] glass excluded from capture"),
            Err(error) => crate::logging::warn(&format!(
                "[nex][refract] glass exclusion failed: {error:?} (feedback risk)"
            )),
        }
        // Shown once, cloaked from here on. Revealing a window that was
        // hidden put an empty window over the desktop: a hidden window
        // loses its swapchain image, so the panel stayed see-through
        // until the next present landed. A cloaked window is not
        // composed but stays shown, so the last presented frame is
        // there the instant it is uncloaked.
        set_glass_cloaked(hwnd, true);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNA);
        }

        // No DWM transitions on the glass itself: sync_to_main
        // re-inserts it in z-order on every resize, and an animated
        // insert over a flip swapchain reads as a black flash.
        {
            use windows_sys::Win32::Graphics::Dwm::{
                DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
            };
            let off = 1_i32;
            unsafe {
                DwmSetWindowAttribute(
                    hwnd.0 as *mut std::ffi::c_void,
                    DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                    &off as *const _ as *const std::ffi::c_void,
                    std::mem::size_of_val(&off) as u32,
                );
            }
        }
        // The companion HWND must not add a second system border either.
        unsafe {
            let none = 0xFFFFFFFE_u32; // DWMWA_COLOR_NONE
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd.0, windows_sys::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR as u32,
                &none as *const _ as *const _, std::mem::size_of_val(&none) as u32,
            );
        }
        crate::logging::info(&format!(
            "[nex][refract] glass top-level hwnd={hwnd:?} {width}x{height}px at ({x},{y})"
        ));
        Ok(GlassWindow {
            hwnd,
            hwnd_size: std::cell::Cell::new((width, height)),
            last_region: std::cell::Cell::new(None),
            last_frame: std::cell::Cell::new(None),
            region: std::cell::Cell::new(None),
        })
    }

    fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Grow the HWND if the max panel outgrew it (DPI/scale change).
    /// Steady-state resizes never come here: the region clips the
    /// max-size window, so no SetWindowPos churn per resize.
    fn ensure_window_max(&self, main_sys: isize, max_w: u32, max_h: u32) {
        let (max_w, max_h) = (max_w + SHADOW_MARGIN * 2, max_h + SHADOW_MARGIN * 2);
        let cur = self.hwnd_size.get();
        if max_w <= cur.0 && max_h <= cur.1 {
            return;
        }
        let Some((x, y)) = main_origin(main_sys) else {
            return;
        };
        let main = HWND(main_sys as *mut std::ffi::c_void);
        if let Err(error) = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(main),
                x - SHADOW_MARGIN as i32,
                y - SHADOW_MARGIN as i32,
                max_w as i32,
                max_h as i32,
                SWP_NOACTIVATE,
            )
        } {
            crate::logging::warn(&format!("[nex][refract] glass grow failed: {error:?}"));
        } else {
            self.hwnd_size.set((max_w, max_h));
            // The old region still clips to the old window; drop it so the
            // next apply_region rebuilds one that covers the grown window.
            self.region.set(None);
        }
    }

    fn show(&self, show: bool) {
        // Visibility is the DWM cloak alone: ShowWindow(SW_HIDE) drops
        // the rendered frame, so un-hiding put an empty window on screen.
        set_glass_cloaked(self.hwnd, !show);
        crate::logging::info(&format!("[nex][refract] glass visible={show}"));
    }
}

/// Frame-independent renderer layers for one panel box. Nothing here is
/// derived from the backdrop, so a box can be rebuilt and reused verbatim.
#[derive(Clone)]
struct SizedGeometry {
    map: ID2D1Bitmap1,
    /// Where the reflected view samples: outward on the border, identity in the
    /// middle, so the rim shows the world around the pane instead of the world
    /// behind it.
    reflection_map: ID2D1Bitmap1,
    /// Fresnel weight of that view per pixel: how much of each pixel is
    /// reflection rather than transmission.
    reflection_mask: ID2D1Bitmap1,
    /// Specular highlight per edge: the spot of light the pointer moves.
    speculars: Vec<ID2D1Bitmap1>,
    depth_grain: ID2D1Bitmap1,
    mask: ID2D1Bitmap1,
    shadow: ID2D1Bitmap1,
}

/// Cache depth. Two is enough: hidden presents the bar box, visible the
/// settled box, and each show promotes its own box, so that pair stays
/// resident without pinning memory for every height a live resize crosses.
const GEOMETRY_CACHE_DEPTH: usize = 2;

/// Most-recently-used bounding cache keyed by (panel width, height, scale).
/// A hit promotes, an insert evicts the oldest.
struct GeometryCache<T> {
    entries: Vec<((u32, u32, u64), T)>,
}

impl<T: Clone> GeometryCache<T> {
    fn new() -> Self {
        Self { entries: Vec::new() }
    }

    fn get(&mut self, key: (u32, u32, u64)) -> Option<T> {
        let index = self.entries.iter().position(|(k, _)| *k == key)?;
        let entry = self.entries.remove(index);
        let value = entry.1.clone();
        self.entries.insert(0, entry);
        Some(value)
    }

    fn put(&mut self, key: (u32, u32, u64), value: T) {
        self.entries.retain(|(k, _)| *k != key);
        self.entries.insert(0, (key, value));
        self.entries.truncate(GEOMETRY_CACHE_DEPTH);
    }
}

/// Worker-owned renderer: every D3D/D2D object. Built once at max
/// panel size; panel-size changes rebuild content bitmaps only — the
/// buffers (and HWND) never resize, so presents never invalidate.
/// The bar's window, published by its thread once the reserve is live.
///
/// The bar thread creates the window after this worker has already started, and the
/// strip's glass has to be created against it - so the handle arrives late and the
/// worker reads it per pass rather than taking it at startup. Zero means "no bar",
/// which is the steady state while `bar_enabled` is false.
static BAR_SYS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Publish the bar's window so the glass worker can put a strip behind it.
///
/// Called from the host thread when the bar thread hands the handle over. The
/// worker owns every D3D object; this is only the address it needs.
pub(crate) fn set_bar_window(hwnd: isize) {
    BAR_SYS.store(hwnd, Ordering::SeqCst);
}

/// Whether the bar's strip should show glass right now.
///
/// The bar thread owns this: it is `!background.is_opaque()`, the same rule the
/// page uses to drop its surface. The glass window sits ABOVE the bar page in
/// z-order, so a pane left presenting covered the opaque page the user asked
/// for - dark and light modes read as glass. `false` parks (cloaks) the pane so
/// the solid page underneath is what shows.
static BAR_SHOWN: AtomicBool = AtomicBool::new(true);

pub(crate) fn set_bar_glass_shown(shown: bool) {
    BAR_SHOWN.store(shown, Ordering::SeqCst);
}

/// The strip pane's look, as the bar thread hands it over.
///
/// Material and fill are two atomics but one decision, and the worker applies
/// both before it presents: a theme change that landed material-then-colour
/// showed the previous surface for a frame or two - the hop between themes.
static BAR_LOOK: AtomicU32 = AtomicU32::new(u32::MAX);

/// Hand the bar thread's look to one engine.
fn apply_bar_look(engine: &Engine) {
    let key = BAR_LOOK.load(Ordering::SeqCst);
    if key == u32::MAX {
        return;
    }
    // One line per change: "the host asked for opaque" and "the pane paints
    // opaque" are the two halves a strip that stayed transparent failed between.
    static APPLIED: AtomicU32 = AtomicU32::new(u32::MAX);
    if APPLIED.swap(key, Ordering::SeqCst) != key {
        crate::logging::info(&format!(
            "[nex][bar] strip look {} fill=#{:06x}",
            match key >> 24 {
                0 => "lens",
                1 => "acrylic",
                _ => "solid",
            },
            key & 0x00ff_ffff,
        ));
    }
    let material = match key >> 24 {
        0 => PanelMaterial::Lens,
        1 => PanelMaterial::Acrylic,
        _ => PanelMaterial::Opaque,
    };
    engine.set_material(material);
    engine.set_solid(key & 0x00ff_ffff);
}

/// `PanelMaterial` in the high byte, the GDI fill (`0x00BBGGRR`) in the low 24.
fn bar_look_key(material: PanelMaterial, solid: u32) -> u32 {
    let tag = match material {
        PanelMaterial::Lens => 0u32,
        PanelMaterial::Acrylic => 1,
        PanelMaterial::Opaque => 2,
    };
    (tag << 24) | (solid & 0x00ff_ffff)
}

pub(crate) fn set_bar_look(material: PanelMaterial, solid: u32) {
    BAR_LOOK.store(bar_look_key(material, solid), Ordering::SeqCst);
}

/// The strip's backdrop palette, as the worker scored it over the strip's own
/// rect rather than the panel's.
///
/// The bar's page draws its text on refracted wallpaper, so the config theme is
/// the wrong answer for what the text can be read against: a mostly-bright strip
/// needs dark text whatever the theme says. The panel's page already reads this
/// from its snapshot; the bar's page could not, because `barState` did not carry
/// it - and light grey on a pale wallpaper is the CIQ-322 failure at 1.4:1.
static BAR_LIGHT: AtomicBool = AtomicBool::new(false);
/// Adaptive ink: how far the text tokens move toward pure white/black, 0-100.
static BAR_INK: AtomicU8 = AtomicU8::new(0);

pub(crate) fn bar_glass_light() -> bool {
    BAR_LIGHT.load(Ordering::SeqCst)
}

pub(crate) fn bar_glass_ink() -> u8 {
    BAR_INK.load(Ordering::SeqCst)
}

fn set_bar_palette(light: bool, ink: u8) {
    BAR_LIGHT.store(light, Ordering::SeqCst);
    BAR_INK.store(ink, Ordering::SeqCst);
}

/// Whether the bar's strip pane is presenting right now.
///
/// The bar thread reads this per poll and pushes it to the page as `native`, so
/// the page drops its painted surface exactly when there is glass behind it and
/// keeps the opaque token when there is not. Set only after a present succeeds,
/// and cleared when the pane is dropped or the device goes with it: a lost device
/// has to leave a legible strip rather than a hole, so the page must be told.
static BAR_GLASS_LIVE: AtomicBool = AtomicBool::new(false);

/// Whether a bar pane has presented a frame since the device was last (re)built.
///
/// One order: the bar thread polls it a second apart and a flip is a state push,
/// so this only has to be as fresh as the next tick.
pub(crate) fn bar_glass_live() -> bool {
    BAR_GLASS_LIVE.load(Ordering::SeqCst)
}

/// Set the strip's live flag, logging the transition once.
///
/// The present path calls this every pass, so the swap is what keeps the log to
/// the two moments that matter: the first frame behind the strip, and the frame
/// the pane went away.
fn set_bar_glass_live(live: bool) {
    if BAR_GLASS_LIVE.swap(live, Ordering::SeqCst) != live {
        crate::logging::info(&format!("[nex][bar] strip glass live={live}"));
    }
}

/// Whether the bar's page window is out of the capture right now (CIQ-351).
///
/// The bar thread owns the page's affinity and publishes what it applied; the
/// worker reads it to know which frames were taken without the page, which is
/// all the blackout guard below needs.
static BAR_PAGE_EXCLUDED: AtomicBool = AtomicBool::new(false);

/// The guard tripped: excluding the page blacked the strip in the capture, so
/// the page goes back in for the rest of the session. Sticky on purpose - a
/// strip that flips between black and glass is worse than the old copy.
static BAR_EXCLUSION_BLACKOUT: AtomicBool = AtomicBool::new(false);

/// Record the page's applied capture affinity (bar thread).
pub(crate) fn note_bar_page_excluded(excluded: bool) {
    BAR_PAGE_EXCLUDED.store(excluded, Ordering::SeqCst);
}

/// Whether excluding the page was seen to black out the strip (bar thread reads).
pub(crate) fn bar_exclusion_blacked_out() -> bool {
    BAR_EXCLUSION_BLACKOUT.load(Ordering::SeqCst)
}

/// Every pixel of a backdrop sample is black: what the capture holds where a
/// window it cannot see through used to be. BGRA, alpha ignored; a channel of
/// 1-2 is still black (the downsample's rounding), 3 and up is a picture.
fn sample_is_black(pixels: &[u8]) -> bool {
    !pixels.is_empty()
        && pixels
            .chunks_exact(4)
            .all(|px| px[0] <= 2 && px[1] <= 2 && px[2] <= 2)
}

/// How long after an exclusion lands before its frames count: DWM applies the
/// affinity on its next composition, and the frames in between still hold the
/// page.
const BLACKOUT_SETTLE_MS: u64 = 250;

/// Consecutive all-black strip frames, after the settle, that prove the blackout.
/// Few, because the duplicator only delivers a frame when the screen changes and
/// the strip shows black for as long as the guard waits.
const BLACKOUT_FRAMES: u32 = 3;

/// Safety net for the page's capture exclusion (CIQ-351).
///
/// f317bcee excluded the page and the strip went black; c42519cc put it back.
/// That page was a redirected window, and the page is a composition window now -
/// the same kind as the launcher's, whose exclusion has never blacked anything -
/// but nobody can prove on this side of the hardware that the redirection
/// surface was the whole story. So the worker watches: if every frame after the
/// exclusion settles reads pure black over the strip, and the strip was not pure
/// black before it, the exclusion is what did it, and the page goes back in.
/// A truly black wallpaper reads black both before and after, so it never trips.
#[derive(Debug, Default)]
struct BlackoutGuard {
    /// When the first frame taken with the page excluded arrived.
    excluded_since: Option<u64>,
    black_frames: u32,
    /// The strip read pure black on the last frame that still held the page.
    before_black: bool,
    tripped: bool,
}

impl BlackoutGuard {
    /// Feed one presented strip frame. Returns true on the frame that trips.
    fn observe(&mut self, excluded: bool, black: bool, now_ms: u64) -> bool {
        if self.tripped {
            return false;
        }
        if !excluded {
            self.excluded_since = None;
            self.black_frames = 0;
            self.before_black = black;
            return false;
        }
        let since = *self.excluded_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < BLACKOUT_SETTLE_MS {
            return false;
        }
        if !black || self.before_black {
            self.black_frames = 0;
            return false;
        }
        self.black_frames += 1;
        if self.black_frames >= BLACKOUT_FRAMES {
            self.tripped = true;
            return true;
        }
        false
    }
}

/// The composition swapchain for one surface.
///
/// A surface is a window: the panel's, and - in phase 4 - the bar's. What belongs
/// here is everything that is per-window rather than per-desktop: the swapchain
/// DirectComposition presents and the composition tree that ties it to the window.
///
/// The desktop capture does *not* live here. DXGI allows one duplicator per
/// output - a second `DuplicateOutput` on the same monitor fails
/// `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`, which is why the bar cannot simply be a
/// second `GlassLayer`. A second surface is a second `Presenter` over one shared
/// feed, never a second capture.
struct Presenter {
    swapchain: IDXGISwapChain1,
    /// Composition tree: the backbuffer alpha carries the rounded silhouette.
    /// DirectComposition composes in device pixels, so the visual keeps its
    /// identity transform and the buffer maps 1:1.
    ///
    /// Held, not read: dropping the device/target/visual would tear the tree
    /// down and blank the layer.
    #[allow(dead_code)]
    dcomp: IDCompositionDevice,
    #[allow(dead_code)]
    target: IDCompositionTarget,
    #[allow(dead_code)]
    visual: IDCompositionVisual,
}

impl Presenter {
    fn create(device: &ID3D11Device, hwnd: HWND, width: u32, height: u32) -> Result<Self, String> {
        let factory: IDXGIFactory2 =
            unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
                .map_err(|e| format!("CreateDXGIFactory2 failed: {e:?}"))?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        // Composition, not HWND presentation: the backbuffer alpha is the
        // surface silhouette, so the rounded edge is antialiased by the
        // compositor instead of quantised by a GDI window region.
        let swapchain: IDXGISwapChain1 =
            unsafe { factory.CreateSwapChainForComposition(device, &desc, None) }
                .map_err(|e| format!("composition swapchain failed: {e:?}"))?;
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("QI IDXGIDevice failed: {e:?}"))?;
        let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device) }
            .map_err(|e| format!("DCompositionCreateDevice failed: {e:?}"))?;
        let target: IDCompositionTarget = unsafe { dcomp.CreateTargetForHwnd(hwnd, true) }
            .map_err(|e| format!("composition target failed: {e:?}"))?;
        let visual: IDCompositionVisual = unsafe { dcomp.CreateVisual() }
            .map_err(|e| format!("composition visual failed: {e:?}"))?;
        unsafe {
            visual
                .SetContent(&swapchain)
                .map_err(|e| format!("composition content failed: {e:?}"))?;
            target
                .SetRoot(&visual)
                .map_err(|e| format!("composition root failed: {e:?}"))?;
            dcomp
                .Commit()
                .map_err(|e| format!("composition commit failed: {e:?}"))?;
        }
        Ok(Self {
            swapchain,
            dcomp,
            target,
            visual,
        })
    }

    /// Present the backbuffer. `Present(0)` avoids the extra vblank wait that
    /// throttled the glass to ~20 FPS while the desktop was also presenting.
    fn present(&self) -> Result<(), String> {
        unsafe {
            self.swapchain
                .Present(0, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0))
        }
        .ok()
        .map_err(|e| format!("Present failed: {e:?}"))?;
        Ok(())
    }

    fn resize(&self, width: u32, height: u32) -> Result<(), String> {
        unsafe {
            self.swapchain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .map_err(|e| format!("ResizeBuffers failed: {e:?}"))
    }
}

struct Engine {
    /// Corner radius of the surface's silhouette, logical px. The panel rounds
    /// at `CORNER_RADIUS`; a full-width strip passes 0 so its edges are square.
    corner_radius: f32,
    scale: f64,
    /// Adapter the device was created on. Compared against the adapter that owns
    /// the panel's current monitor, because a device on the wrong adapter can
    /// never duplicate that output - it fails at `DuplicateOutput` forever, with
    /// nothing in the failure to say which of several faults it is.
    adapter_luid: Option<i64>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Where the rendered frame goes. Per window; the capture below is per
    /// desktop. See `Presenter` for why those are separate.
    presenter: Presenter,
    d2d: ID2D1DeviceContext,
    /// Size-agnostic effect graph, built once. Resizes replace source,
    /// geometry and lighting bitmaps without rebuilding the graph.
    blur: ID2D1Effect,
    tight_blur: ID2D1Effect,
    scatter_mask: ID2D1Effect,
    masked_blur: ID2D1Effect,
    scatter: ID2D1Effect,
    /// Backdrop vibrancy: blur output lifted before the bend.
    saturate: ID2D1Effect,
    displace: ID2D1Effect,
    red_displace: ID2D1Effect,
    blue_displace: ID2D1Effect,
    channels: [ID2D1Effect; 3],
    optical_output: ID2D1Effect,
    /// Reflected view of the surroundings, blended over the transmitted one by
    /// Fresnel weight. This is the rim: an image, not a highlight.
    reflect_displace: ID2D1Effect,
    reflect_alpha: ID2D1Effect,
    reflect_blend: ID2D1Effect,
    /// Specular highlight bitmaps, one per edge.
    speculars: Vec<ID2D1Bitmap1>,
    depth_grain: Option<ID2D1Bitmap1>,
    local_tint: Option<ID2D1Bitmap1>,
    /// Panel-sized premultiplied alpha mask: 1 inside the rounded shape,
    /// 0 outside, 1 px analytic AA. Composed with DESTINATION_IN.
    mask: Option<ID2D1Bitmap1>,
    /// Contact shadow around the panel: premultiplied black with the panel
    /// interior cleared, drawn after the mask so it only reaches outward.
    shadow: Option<ID2D1Bitmap1>,
    /// Box-keyed copies of the layer set above. Every show re-lays the panel
    /// at a height it has already used, and regenerating them costs ~40ms at
    /// 700x441 on a pass whose frame the reveal is waiting for — so a repeat
    /// box is a refcount bump, not work.
    geometry: GeometryCache<SizedGeometry>,
    tint_grid: std::cell::RefCell<Option<Vec<[f32; 4]>>>,
    light_direction: std::cell::Cell<(f32, f32, bool)>,
    /// Which material the next frame draws: the lens (glass) or the flat
    /// frosted sheet (acrylic). Held here so `present_shader` picks the look
    /// per frame; the lens path itself is untouched.
    material: std::cell::Cell<PanelMaterial>,
    source: Option<ID2D1Bitmap1>,
    /// GPU-resident backdrop crop the source bitmap wraps; captured
    /// frames are copied straight into it (no CPU round trip).
    source_tex: Option<ID3D11Texture2D>,
    /// The middle zoom, applied once per frame as a source-space scale. It
    /// lives here rather than in the displacement map so the show swell -
    /// which scales the map - cannot animate it.
    zoom: Option<ID2D1Bitmap1>,
    /// 16x16 GPU downsample of the source, read back for material/tint
    /// statistics. One kilobyte per frame instead of the full panel.
    sample_tex: ID3D11Texture2D,
    /// Two staging mirrors so the readback never maps the copy the GPU may
    /// still be writing: read last frame's, write this frame's.
    sample_staging: [ID3D11Texture2D; 2],
    /// Staging slot to copy into next, and the slot holding the last copy.
    sample_next: std::cell::Cell<usize>,
    sample_prev: std::cell::Cell<Option<usize>>,
    sample_target: ID2D1Bitmap1,
    map: Option<ID2D1Bitmap1>,
    /// D2D target per swapchain buffer, keyed by the buffer's COM identity.
    /// Flip-model buffers alternate, so rebuilding the wrapper every frame
    /// is pure churn; the cache is dropped when ResizeBuffers replaces the
    /// textures (see `resize_buffers`).
    targets: std::cell::RefCell<Vec<(usize, ID2D1Bitmap1)>>,
    tint_brush: ID2D1SolidColorBrush,
    /// The strip's solid colour, premultiplied share `[r, g, b, a]` in 0..1. Read
    /// by `present_shader` only when the material is `Opaque`.
    solid: std::cell::Cell<[f32; 4]>,
    /// Swapchain buffer size (max panel; grow-only).
    width: u32,
    height: u32,
    /// Currently rendered panel size (top-left of the buffers; the
    /// glass region clips the rest).
    panel_w: u32,
    panel_h: u32,
    /// The material as one pixel shader. `None` when its bytecode is missing,
    /// in which case the effect graph below still draws a material.
    glass_ps: Option<glass_ps::GlassPs>,
    /// The wash last handed to the shader path, kept so a steady frame keeps
    /// its tint without rebuilding it.
    wash: std::cell::Cell<(f32, f32, f32, f32)>,
}

/// Pick the DXGI adapter that owns the monitor the panel lives on. On
/// hybrid-GPU laptops (Optimus / AMD dual) the display output is on the
/// iGPU adapter while the system-default device may be the dGPU; creating
/// the device on the default adapter makes every later `DuplicateOutput`
/// fail with a device/adapter mismatch and the glass never presents. Falls
/// back to `None` (system default) when no adapter owns the monitor.
fn adapter_for_monitor(monitor: HMONITOR) -> Option<IDXGIAdapter> {
    let factory: IDXGIFactory = unsafe {
        CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?
    };
    let mut ai = 0u32;
    loop {
        let adapter: IDXGIAdapter = match unsafe { factory.EnumAdapters(ai) } {
            Ok(a) => a,
            Err(_) => break,
        };
        ai += 1;
        let mut oi = 0u32;
        loop {
            let output: IDXGIOutput = match unsafe { adapter.EnumOutputs(oi) } {
                Ok(o) => o,
                Err(_) => break,
            };
            oi += 1;
            let matches = unsafe {
                output
                    .GetDesc()
                    .map(|desc| desc.Monitor == monitor)
                    .unwrap_or(false)
            };
            if matches {
                return Some(adapter);
            }
        }
    }
    None
}

/// Identity of an adapter, for asking "is this still the GPU the panel is on".
///
/// The LUID is what DXGI itself uses to tell two adapters apart, so two hybrids
/// with an iGPU on both sides still compare unequal when they are different
/// hardware, and a dock moving the panel to the dGPU's output compares unequal
/// when it should.
fn adapter_luid(adapter: &IDXGIAdapter) -> Option<i64> {
    let desc = unsafe { adapter.GetDesc() }.ok()?;
    Some(((desc.AdapterLuid.HighPart as i64) << 32) | (desc.AdapterLuid.LowPart as i64))
}

/// Which adapter owns this monitor, if any adapter does.
fn monitor_adapter_luid(monitor: HMONITOR) -> Option<i64> {
    adapter_for_monitor(monitor).and_then(|adapter| adapter_luid(&adapter))
}

/// Did the device stop being the right one for this monitor?
///
/// Two faults look identical from the outside, because both only ever show up as
/// `Capture::start` failing forever: the device was removed under us (a driver
/// reset or update), or the panel moved to a display owned by another adapter (a
/// dock, an external monitor on the dGPU). Neither is fixed by retrying against
/// the same device, which is what the loop used to do until the process exited.
///
/// `device_removed` carries the reason string when `GetDeviceRemovedReason` says
/// the device is dead; `None` when it is healthy.
fn device_is_wrong(
    device_removed: Option<&str>,
    engine_luid: Option<i64>,
    monitor_luid: Option<i64>,
) -> bool {
    if device_removed.is_some() {
        return true;
    }
    // Unknown on either side means the machine does not distinguish adapters the
    // way this check assumes (or the monitor owns none), and a rebuild costs the
    // whole geometry pass. Retrying is the better mistake of the two.
    match (engine_luid, monitor_luid) {
        (Some(engine), Some(monitor)) => engine != monitor,
        _ => false,
    }
}

/// Is the device alive? `Some(reason)` when Direct3D says it was removed.
///
/// Reading this is how a TDR becomes known. Without it the worker only learns
/// about it indirectly, from the same counter that also counts "another process
/// holds the output", so the two cannot be told apart in the log.
fn device_removed_reason(device: &ID3D11Device) -> Option<String> {
    if let Some(forced) = forced_device_loss() {
        return Some(forced);
    }
    unsafe { device.GetDeviceRemovedReason() }
        .err()
        .map(|error| format!("{error:?}"))
}

/// Report one device removal that did not happen, so the rebuild path can be
/// watched on hardware that cannot be made to fail.
///
/// `NEX_REFRACT_FORCE_DEVICE_LOSS=1` makes the next capture-start refusal answer
/// "the device was removed", once. Forcing a real TDR needs `dxcap -forcetdr` from
/// the Windows SDK Graphics Tools, which is an admin install most machines do not
/// have; without this hook the only way to find out whether a removed device
/// recovers the glass is to wait for a driver update to do it for real. The line
/// it logs says the loss was forced, so a log is never mistaken for a fault.
///
/// One-shot on purpose: a permanent "removed" would rebuild the engine on every
/// pass and prove nothing about recovery.
fn forced_device_loss_requested() -> bool {
    std::env::var("NEX_REFRACT_FORCE_DEVICE_LOSS")
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            )
        })
        .unwrap_or(false)
}

/// Refuse one capture start, so the recovery path below is reached on demand.
fn forced_capture_refusal() -> Option<String> {
    static PENDING: AtomicBool = AtomicBool::new(true);
    if forced_device_loss_requested() && PENDING.swap(false, Ordering::SeqCst) {
        return Some("forced by NEX_REFRACT_FORCE_DEVICE_LOSS (not a real fault)".to_string());
    }
    None
}

fn forced_device_loss() -> Option<String> {
    static PENDING: AtomicBool = AtomicBool::new(true);
    let wanted = forced_device_loss_requested();
    if wanted && PENDING.swap(false, Ordering::SeqCst) {
        return Some("forced by NEX_REFRACT_FORCE_DEVICE_LOSS (not a real fault)".to_string());
    }
    None
}

/// The one Direct3D device the overlay draws from.
///
/// DXGI allows one `DuplicateOutput` per output, so the bar and the panel have to
/// read one capture. They have to share its *device* too: a texture created on one
/// device is not readable by another without shared handles, and two devices over
/// one monitor is exactly the cost the strip does not justify. So the device is
/// acquired once and every surface's [`Engine`] is built over it.
///
/// Acquired again, not kept, across a capture rebuild: a removed device is the
/// thing the rebuild exists to recover from, and holding a dead one would make the
/// recovery a no-op.
struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    adapter_luid: Option<i64>,
    feature_level: D3D_FEATURE_LEVEL,
}

impl Gpu {
    fn acquire(hwnd: HWND) -> Result<Gpu, String> {
        use windows::Win32::Graphics::Direct3D11::D3D11CreateDevice;
        let monitor = unsafe {
            windows::Win32::Graphics::Gdi::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        // Remembered so a later capture failure can ask whether this device is
        // still the one that owns the monitor.
        let mut built_luid: Option<i64> = None;
        let (device, context, feature_level) = if let Some(adapter) = adapter_for_monitor(monitor) {
            built_luid = adapter_luid(&adapter);
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut feature_level = D3D_FEATURE_LEVEL_11_0;
            unsafe {
                D3D11CreateDevice(
                    Some(&adapter),
                    windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE(std::ptr::null_mut()),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device as *mut _),
                    Some(&mut feature_level as *mut _),
                    Some(&mut context as *mut _),
                )
                .map_err(|e| format!("D3D11CreateDevice (adapter) failed: {e:?}"))?;
            }
            (
                device.ok_or("D3D11CreateDevice returned no device")?,
                context.ok_or("D3D11CreateDevice returned no context")?,
                feature_level,
            )
        } else {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut feature_level = D3D_FEATURE_LEVEL_11_0;
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE(std::ptr::null_mut()),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device as *mut _),
                    Some(&mut feature_level as *mut _),
                    Some(&mut context as *mut _),
                )
                .map_err(|e| format!("D3D11CreateDevice failed: {e:?}"))?;
            }
            (
                device.ok_or("D3D11CreateDevice returned no device")?,
                context.ok_or("D3D11CreateDevice returned no context")?,
                feature_level,
            )
        };
        Ok(Gpu {
            device,
            context,
            adapter_luid: built_luid,
            feature_level,
        })
    }
}

impl Engine {
    /// Acquire a device and build the engine over it, for the probe tests.
    #[cfg(test)]
    fn build_for_test(hwnd: HWND, buf_w: u32, buf_h: u32, panel_w: u32, panel_h: u32) -> Result<Engine, String> {
        let gpu = Gpu::acquire(hwnd)?;
        Engine::build(&gpu, hwnd, buf_w, buf_h, panel_w, panel_h, CORNER_RADIUS)
    }

    /// Build everything at max-panel buffers with the current panel
    /// content size: device, swapchain (first working desc wins), D2D
    /// graph, and effect resources.
    fn build(gpu: &Gpu, hwnd: HWND, buf_w: u32, buf_h: u32, panel_w: u32, panel_h: u32, corner_radius: f32) -> Result<Engine, String> {
        // COM refs clone as the same object, so the engine can own its handles
        // while every surface still draws from one device.
        let device = gpu.device.clone();
        let context = gpu.context.clone();
        let built_luid = gpu.adapter_luid;
        let feature_level = gpu.feature_level;

        let presenter = Presenter::create(&device, hwnd, buf_w, buf_h)?;
        // The adapter is named because it is the thing a later `DuplicateOutput`
        // refusal is measured against: without it, a log from a user's machine
        // cannot say which GPU the glass was built on when the output went away.
        crate::logging::info(&format!(
            "[nex][refract] swapchain ok via composition+premultiplied (adapter {})",
            built_luid.map(|l| format!("{l:x}")).unwrap_or_else(|| "system default".to_string())
        ));

        let d2d = d2d_setup(&device)?;
        let range = lens_range(panel_w, panel_h, 1.0);
        crate::logging::info(&format!(
            "[nex][refract] d2d effect ready blur={BLUR_STDDEV} frost={FROST} sat={SATURATION} bend={} range={range}px reflect={REFLECT_SHIFT}px max={REFLECT_MAX} margin={BEZEL_MARGIN}px pad={BLUR_PAD}",
            bend_scale(range)
        ));
        let tint_brush: ID2D1SolidColorBrush = unsafe {
            d2d.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: TINT_DARK.0,
                    g: TINT_DARK.1,
                    b: TINT_DARK.2,
                    a: TINT_MIN_ALPHA + (TINT_MAX_ALPHA - TINT_MIN_ALPHA) * 0.5,
                },
                None,
            )
            .map_err(|e| format!("glass tint brush failed: {e:?}"))?
        };
        let blur: ID2D1Effect = unsafe {
            d2d.CreateEffect(&CLSID_D2D1GaussianBlur as *const _)
                .map_err(|e| format!("blur CreateEffect failed: {e:?}"))?
        };
        unsafe {
            blur
                .SetValue(
                    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &BLUR_STDDEV.to_ne_bytes(),
                )
                .map_err(|e| format!("blur SetValue failed: {e:?}"))?;
        }
        set_blur_quality(&blur)?;
        let saturate: ID2D1Effect = unsafe {
            d2d.CreateEffect(&CLSID_D2D1ColorMatrix as *const _)
                .map_err(|e| format!("saturation CreateEffect failed: {e:?}"))?
        };
        set_color_matrix(&saturate, &saturation_matrix(SATURATION))?;
        unsafe {
            saturate
                .SetValue(
                    D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT.0 as u32,
                    D2D1_PROPERTY_TYPE_BOOL,
                    &1_i32.to_ne_bytes(),
                )
                .map_err(|e| format!("saturation SetValue failed: {e:?}"))?;
        }
        let displace = displacement_effect(&d2d)?;
        let tight_blur = create_effect(&d2d, &CLSID_D2D1GaussianBlur)?;
        set_float(&tight_blur, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0, RIM_BLUR_STDDEV)?;
        set_blur_quality(&tight_blur)?;
        // The map's blue channel carries a smooth wide-blur weight. RG
        // remain the signed lens normals; alpha remains fully opaque.
        let scatter_mask = create_effect(&d2d, &CLSID_D2D1ColorMatrix)?;
        let mut mask_matrix = [0.0; 20];
        // ColorMatrix premultiplies its output: use alpha only (RGB zero)
        // since AlphaMask consumes just alpha, not the mask's color.
        mask_matrix[11] = 1.0;
        set_color_matrix(&scatter_mask, &mask_matrix)?;
        let masked_blur = create_effect(&d2d, &CLSID_D2D1AlphaMask)?;
        let scatter = create_effect(&d2d, &CLSID_D2D1Composite)?;
        let red_displace = displacement_effect(&d2d)?;
        let blue_displace = displacement_effect(&d2d)?;
        let channels = [
            create_effect(&d2d, &CLSID_D2D1ColorMatrix)?,
            create_effect(&d2d, &CLSID_D2D1ColorMatrix)?,
            create_effect(&d2d, &CLSID_D2D1ColorMatrix)?,
        ];
        for (channel, effect) in channels.iter().enumerate() {
            let mut matrix = [0.0; 20];
            matrix[channel * 5] = 1.0;
            matrix[15] = 1.0;
            set_color_matrix(effect, &matrix)?;
        }
        // The reflected view: the same captured image, sampled where the
        // surroundings are, with its alpha replaced by the Fresnel weight so
        // the blend between the two views is the physics rather than a paint.
        let reflect_displace = displacement_effect(&d2d)?;
        let reflect_alpha = create_effect(&d2d, &CLSID_D2D1AlphaMask)?;
        let reflect_blend = create_effect(&d2d, &CLSID_D2D1Composite)?;
        let optical_output = create_effect(&d2d, &CLSID_D2D1Composite)?;
        unsafe {
            optical_output.SetInputCount(3).map_err(|e| format!("RGB inputs: {e:?}"))?;
            optical_output.SetValue(
                D2D1_COMPOSITE_PROP_MODE.0 as u32, D2D1_PROPERTY_TYPE_ENUM,
                &D2D1_COMPOSITE_MODE_PLUS.0.to_ne_bytes(),
            ).map_err(|e| format!("RGB composite: {e:?}"))?;
        }
        // Statistics surface: the source is box-downsampled to 16x16 on
        // the GPU, then only 1 KiB crosses to the CPU. The material and
        // tint grid never need the full captured panel.
        let sample_tex = frame_texture(
            &device,
            SAMPLE_W,
            SAMPLE_H,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as u32 | D3D11_BIND_SHADER_RESOURCE.0 as u32,
            0,
        )?;
        let sample_staging = [
            frame_texture(
                &device,
                SAMPLE_W,
                SAMPLE_H,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?,
            frame_texture(
                &device,
                SAMPLE_W,
                SAMPLE_H,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?,
        ];
        let sample_surface: IDXGISurface = sample_tex
            .cast()
            .map_err(|e| format!("sample QI surface failed: {e:?}"))?;
        let sample_target: ID2D1Bitmap1 = unsafe {
            d2d.CreateBitmapFromDxgiSurface(
                &sample_surface,
                Some(&bitmap_props(D2D1_BITMAP_OPTIONS_TARGET) as *const _),
            )
            .map_err(|e| format!("sample target failed: {e:?}"))?
        };
        let glass_ps = match glass_ps::GlassPs::new(&device, &context) {
            Ok(ps) => {
                crate::logging::info(
                    "[nex][glass] shader material ready (one analytic pass: bend, frost, rim, tint)",
                );
                Some(ps)
            }
            Err(why) => {
                crate::logging::warn(&format!("{why}; the effect graph draws instead"));
                None
            }
        };
        let mut engine = Engine {
            corner_radius,
            scale: 1.0,
            adapter_luid: built_luid,
            glass_ps,
            wash: std::cell::Cell::new((0.0, 0.0, 0.0, 0.0)),
            // Default solid fill: the panel's graphite, opaque. Only used when the
            // surface carries `PanelMaterial::Opaque`.
            solid: std::cell::Cell::new([0.071, 0.071, 0.071, 1.0]),
            device,
            context,
            presenter,
            d2d,
            source: None,
            source_tex: None,
            zoom: None,
            sample_tex,
            sample_staging,
            sample_next: std::cell::Cell::new(0),
            sample_prev: std::cell::Cell::new(None),
            sample_target,
            map: None,
            targets: std::cell::RefCell::new(Vec::new()),
            tint_brush,
            width: buf_w,
            height: buf_h,
            panel_w,
            panel_h,
            blur,
            tight_blur,
            scatter_mask,
            masked_blur,
            scatter,
            saturate,
            displace,
            red_displace,
            blue_displace,
            channels,
            optical_output,
            reflect_displace,
            reflect_alpha,
            reflect_blend,
            speculars: Vec::new(),
            depth_grain: None,
            local_tint: None,
            mask: None,
            shadow: None,
            geometry: GeometryCache::new(),
            tint_grid: std::cell::RefCell::new(None),
            light_direction: std::cell::Cell::new((0.0, 0.0, true)),
            material: std::cell::Cell::new(PanelMaterial::default()),
        };
        engine.rebuild_content()?;
        Ok(engine)
    }

    /// Rebuild the capture source and the frame-independent geometry at the
    /// current panel size. Live frames replace only the source and tint.
    fn rebuild_content(&mut self) -> Result<(), String> {
        let (w, h) = (
            self.panel_w as usize + BLUR_PAD as usize * 2,
            self.panel_h as usize + BLUR_PAD as usize * 2,
        );
        let props = bitmap_props(D2D1_BITMAP_OPTIONS_NONE);
        // Captured frames land in this texture on the GPU, so the effect
        // graph samples it directly. Clear it once: D3D leaves fresh
        // textures undefined, and a resize must not show that garbage.
        let source_tex = frame_texture(
            &self.device,
            w as u32,
            h as u32,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            0,
        )?;
        let clear = vec![0u8; w * h * 4];
        let resource: ID3D11Resource = source_tex
            .cast()
            .map_err(|e| format!("source QI resource failed: {e:?}"))?;
        unsafe {
            self.context.UpdateSubresource(
                &resource,
                0,
                None,
                clear.as_ptr() as *const _,
                (w * 4) as u32,
                0,
            );
        }
        let source_surface: IDXGISurface = source_tex
            .cast()
            .map_err(|e| format!("source QI surface failed: {e:?}"))?;
        let source: ID2D1Bitmap1 = unsafe {
            self.d2d
                .CreateBitmapFromDxgiSurface(&source_surface, Some(&props as *const _))
                .map_err(|e| format!("source bitmap failed: {e:?}"))?
        };
        let key = (self.panel_w, self.panel_h, self.scale.to_bits());
        let geometry = match self.geometry.get(key) {
            Some(cached) => cached,
            None => {
                let built = self.build_geometry()?;
                self.geometry.put(key, built.clone());
                built
            }
        };
        let map = geometry.map.clone();
        // The graph samples the zoomed copy, not the crop itself: the zoom is
        // a constant of the glass, so it is drawn per frame and never scaled
        // by the show swell the way the displacement map is.
        let zoom: ID2D1Bitmap1 = unsafe {
            self.d2d
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: w as u32,
                        height: h as u32,
                    },
                    None,
                    0,
                    &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET) as *const _,
                )
                .map_err(|e| format!("zoom bitmap failed: {e:?}"))?
        };
        // Re-point the shared effect graph at the new bitmaps. Effects
        // are size-agnostic; only the bitmaps track the panel.
        unsafe {
            self.blur.SetInput(0, &zoom, true);
            self.tight_blur.SetInput(0, &zoom, true);
            self.scatter_mask.SetInput(0, &map, true);
            self.masked_blur.SetInput(0, &effect_output(&self.blur)?, true);
            self.masked_blur.SetInput(1, &effect_output(&self.scatter_mask)?, true);
            // Composite consumes inputs in order: wide rim over tight center.
            self.scatter.SetInput(0, &effect_output(&self.tight_blur)?, true);
            self.scatter.SetInput(1, &effect_output(&self.masked_blur)?, true);
            self.saturate.SetInput(0, &effect_output(&self.scatter)?, true);
            for (index, lens) in [&self.red_displace, &self.displace, &self.blue_displace].iter().enumerate() {
                lens.SetInput(0, &effect_output(&self.saturate)?, true);
                lens.SetInput(1, &map, true);
                self.channels[index].SetInput(0, &effect_output(lens)?, true);
                self.optical_output.SetInput(index as u32, &effect_output(&self.channels[index])?, true);
            }
            // Transmission first, then the reflected view over it at Fresnel
            // weight. The reflected sample is displaced outward past the panel
            // edge, which is what squeezes the surroundings into the band.
            self.reflect_displace.SetInput(0, &effect_output(&self.blur)?, true);
            self.reflect_displace.SetInput(1, &geometry.reflection_map, true);
            let _ = set_float(
                &self.reflect_displace,
                D2D1_DISPLACEMENTMAP_PROP_SCALE.0,
                REFLECT_SHIFT * self.scale as f32,
            );
            self.reflect_alpha.SetInput(0, &effect_output(&self.reflect_displace)?, true);
            self.reflect_alpha.SetInput(1, &geometry.reflection_mask, true);
            self.reflect_blend.SetInput(0, &effect_output(&self.reflect_alpha)?, true);
            self.reflect_blend.SetInput(1, &effect_output(&self.optical_output)?, true);
        }
        self.source = Some(source);
        self.source_tex = Some(source_tex);
        self.zoom = Some(zoom);
        self.map = Some(map);
        self.speculars = geometry.speculars;
        self.depth_grain = Some(geometry.depth_grain);
        self.mask = Some(geometry.mask);
        self.shadow = Some(geometry.shadow);
        self.local_tint = Some(self.bitmap(4, 4, &[0; 64])?);
        *self.tint_grid.borrow_mut() = None;
        Ok(())
    }

    /// The frame-independent layers for the current panel box: refraction
    /// map, edge lights, depth grain, silhouette mask and contact shadow.
    /// Nothing here depends on the backdrop, so it is a pure function of
    /// (panel width, panel height, scale) and `rebuild_content` caches it.
    fn build_geometry(&self) -> Result<SizedGeometry, String> {
        let (w, h) = (
            self.panel_w as usize + BLUR_PAD as usize * 2,
            self.panel_h as usize + BLUR_PAD as usize * 2,
        );
        let mut map_bytes = vec![128u8; w * h * 4];
        for alpha in map_bytes.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        let panel_map = bezel_bytes_scaled(self.panel_w as usize, self.panel_h as usize, self.scale as f32, self.corner_radius);
        for row in 0..self.panel_h as usize {
            let dst = ((row + BLUR_PAD as usize) * w + BLUR_PAD as usize) * 4;
            let src = row * self.panel_w as usize * 4;
            map_bytes[dst..dst + self.panel_w as usize * 4]
                .copy_from_slice(&panel_map[src..src + self.panel_w as usize * 4]);
        }
        let props = bitmap_props(D2D1_BITMAP_OPTIONS_NONE);
        let map = unsafe {
            self.d2d
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: w as u32,
                        height: h as u32,
                    },
                    Some(map_bytes.as_ptr() as *const _),
                    (w * 4) as u32,
                    &props as *const _,
                )
                .map_err(|e| format!("map CreateBitmap failed: {e:?}"))?
        };
        let layers = surface_layers(self.panel_w as usize, self.panel_h as usize, self.scale as f32, self.corner_radius);
        let mut speculars = Vec::with_capacity(4);
        for bytes in &layers[..4] {
            speculars.push(self.bitmap(self.panel_w, self.panel_h, bytes)?);
        }
        let depth_grain = self.bitmap(self.panel_w, self.panel_h, &layers[4])?;
        // The reflected view samples outside the pane, so its map covers the
        // whole capture with identity (128 = no shift) around the panel box.
        let mut reflect_map_bytes = vec![128u8; w * h * 4];
        for alpha in reflect_map_bytes.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        let panel_reflect =
            reflect_bytes(self.panel_w as usize, self.panel_h as usize, self.scale as f32, self.corner_radius);
        for row in 0..self.panel_h as usize {
            let dst = ((row + BLUR_PAD as usize) * w + BLUR_PAD as usize) * 4;
            let src = row * self.panel_w as usize * 4;
            reflect_map_bytes[dst..dst + self.panel_w as usize * 4]
                .copy_from_slice(&panel_reflect[src..src + self.panel_w as usize * 4]);
        }
        let reflection_map = self.bitmap(w as u32, h as u32, &reflect_map_bytes)?;
        // The mask goes into the graph as an effect input, and effect inputs
        // align at the origin - so it is capture-sized with the panel's own
        // weight copied into the middle, not a panel-sized bitmap that would
        // land 58 px away from the pixels it masks.
        let mut reflection_mask_bytes = vec![0u8; w * h * 4];
        let panel_mask = reflection_mask_bytes_for(
            self.panel_w as usize,
            self.panel_h as usize,
            self.scale as f32,
        );
        for row in 0..self.panel_h as usize {
            let dst = ((row + BLUR_PAD as usize) * w + BLUR_PAD as usize) * 4;
            let src = row * self.panel_w as usize * 4;
            reflection_mask_bytes[dst..dst + self.panel_w as usize * 4]
                .copy_from_slice(&panel_mask[src..src + self.panel_w as usize * 4]);
        }
        let reflection_mask = self.bitmap(w as u32, h as u32, &reflection_mask_bytes)?;
        let mask = self.bitmap(
            self.panel_w,
            self.panel_h,
            &rounded_mask(self.panel_w, self.panel_h, self.scale as f32, self.corner_radius),
        )?;
        let (sw, sh) = (
            self.panel_w + SHADOW_MARGIN * 2,
            self.panel_h + SHADOW_MARGIN * 2,
        );
        let shadow = self.bitmap(
            sw,
            sh,
            &shadow_bytes(
                sw as usize,
                sh as usize,
                self.panel_w as usize,
                self.panel_h as usize,
                SHADOW_MARGIN as usize,
                self.scale as f32,
                self.corner_radius,
            ),
        )?;
        Ok(SizedGeometry {
            map,
            reflection_map,
            reflection_mask,
            speculars,
            depth_grain,
            mask,
            shadow,
        })
    }

    fn bitmap(&self, w: u32, h: u32, bytes: &[u8]) -> Result<ID2D1Bitmap1, String> {
        unsafe { self.d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h },
            Some(bytes.as_ptr() as *const _), w * 4, &bitmap_props(D2D1_BITMAP_OPTIONS_NONE)) }
            .map_err(|e| format!("surface bitmap: {e:?}"))
    }

    /// Copy a captured desktop crop straight into the GPU source texture.
    /// Nothing touches the CPU: the effect graph samples the result.
    /// A crop clamped by the monitor edge is copied at its true offset,
    /// leaving the off-screen remainder as the cleared pad.
    fn copy_crop(
        &self,
        src: &ID3D11Texture2D,
        bx: u32,
        by: u32,
        bw: u32,
        bh: u32,
        dx: u32,
        dy: u32,
    ) -> Result<(), String> {
        let dst = self.source_tex.as_ref().ok_or("no source texture")?;
        let (ew, eh) = (
            self.panel_w + BLUR_PAD * 2,
            self.panel_h + BLUR_PAD * 2,
        );
        if bw == 0
            || bh == 0
            || dx.checked_add(bw).map(|r| r > ew).unwrap_or(true)
            || dy.checked_add(bh).map(|r| r > eh).unwrap_or(true)
        {
            return Err(format!("crop {bw}x{bh} at {dx},{dy} outside source {ew}x{eh}"));
        }
        let right = bx.checked_add(bw).ok_or("crop x overflow")?;
        let bottom = by.checked_add(bh).ok_or("crop y overflow")?;
        let region = D3D11_BOX {
            left: bx,
            top: by,
            front: 0,
            right,
            bottom,
            back: 1,
        };
        unsafe {
            self.context
                .CopySubresourceRegion(dst, 0, dx, dy, 0, src, 0, Some(&region));
        }
        Ok(())
    }

    /// Test-only CPU upload for the offscreen probe (production frames
    /// arrive by GPU copy in `copy_crop`).
    #[cfg(test)]
    fn upload_source(&self, pixels: &[u8], w: u32, h: u32) -> Result<(), String> {
        let tex = self.source_tex.as_ref().ok_or("no source texture")?;
        if w != self.panel_w + BLUR_PAD * 2 || h != self.panel_h + BLUR_PAD * 2 {
            return Err("probe size drift".to_string());
        }
        if pixels.len() != (w * h * 4) as usize {
            return Err("probe pixel size mismatch".to_string());
        }
        let resource: ID3D11Resource = tex
            .cast()
            .map_err(|e| format!("probe QI resource failed: {e:?}"))?;
        unsafe {
            self.context.UpdateSubresource(
                &resource,
                0,
                None,
                pixels.as_ptr() as *const _,
                w * 4,
                0,
            );
        }
        Ok(())
    }

    /// Box-downsample the source to 16x16 on the GPU and read back 1 KiB.
    /// This replaces the old full-panel Map, which was the single largest
    /// per-frame CPU cost.
    fn sample_backdrop(&self) -> Option<Vec<u8>> {
        let source = self.source.as_ref()?;
        let dest = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: SAMPLE_W as f32,
            bottom: SAMPLE_H as f32,
        };
        // The panel's own rect, not the crop around it. `source` carries
        // `BLUR_PAD` of desktop on every side for the rim to sample, and
        // those pixels were deciding the palette: on a 760x520 panel they
        // are ~29% of the sample, so a dark panel over a bright desktop
        // (or the reverse) chose the wrong one.
        let panel = D2D_RECT_F {
            left: BLUR_PAD as f32,
            top: BLUR_PAD as f32,
            right: (BLUR_PAD + self.panel_w) as f32,
            bottom: (BLUR_PAD + self.panel_h) as f32,
        };
        unsafe {
            // D2D's target must not be the swapchain while stats are
            // taken; render_frame rebinds its own target afterwards.
            self.d2d.SetTarget(&self.sample_target);
            self.d2d.BeginDraw();
            self.d2d.DrawBitmap(
                source,
                Some(&dest),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&panel),
                None,
            );
            self.d2d.EndDraw(None, None).ok()?;
            self.d2d.SetTarget(None);
        }
        // Copy this frame out, then read the copy made last frame. Mapping
        // the copy just issued would stall until the GPU drains; a frame of
        // lag costs nothing here (material and tint move at ~4 Hz). The
        // first read after an engine build blocks once, so callers (and the
        // probe tests) get real pixels immediately instead of a placeholder.
        let write_idx = self.sample_next.get();
        let prev = self.sample_prev.get();
        unsafe {
            self.context
                .CopyResource(&self.sample_staging[write_idx], &self.sample_tex);
        }
        self.sample_next.set(1 - write_idx);
        self.sample_prev.set(Some(write_idx));
        let (read_idx, flags) = match prev {
            Some(read) => (read, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32),
            None => (write_idx, 0),
        };
        let mut mapped: D3D11_MAPPED_SUBRESOURCE = unsafe { std::mem::zeroed() };
        if unsafe {
            self.context.Map(
                &self.sample_staging[read_idx],
                0,
                D3D11_MAP_READ,
                flags,
                Some(&mut mapped as *mut _),
            )
        }
        .is_err()
        {
            // Still in flight: keep the current material for this frame.
            return None;
        }
        let mut out = vec![0u8; (SAMPLE_W * SAMPLE_H * 4) as usize];
        for row in 0..SAMPLE_H as usize {
            let src = unsafe {
                (mapped.pData as *const u8).add(row * mapped.RowPitch as usize)
            };
            let dst = row * SAMPLE_W as usize * 4;
            unsafe {
                std::ptr::copy_nonoverlapping(
                    src,
                    out.as_mut_ptr().add(dst),
                    SAMPLE_W as usize * 4,
                );
            }
        }
        unsafe { self.context.Unmap(&self.sample_staging[read_idx], 0) };
        Some(out)
    }

    /// Present the held source with the current material. Callers update
    /// the source (via `copy_crop`) and its statistics first.
    fn present(&self, material: &Material, bend: f32) -> Result<(), String> {
        self.zoom_source()?;
        self.set_tint(material.wash());
        self.set_bend(bend);
        self.render_frame()
    }

    /// Magnify the crop by `MIDDLE_ZOOM` about the pane's centre, in one
    /// source-space draw. The map is left out of it on purpose: the show swell
    /// scales the map, and the zoom must not move with it.
    fn zoom_source(&self) -> Result<(), String> {
        let (Some(source), Some(zoom)) = (&self.source, &self.zoom) else {
            return Ok(());
        };
        let (w, h) = (
            (self.panel_w + BLUR_PAD * 2) as f32,
            (self.panel_h + BLUR_PAD * 2) as f32,
        );
        let inset = zoom_inset();
        let src = D2D_RECT_F {
            left: w * inset,
            top: h * inset,
            right: w * (1.0 - inset),
            bottom: h * (1.0 - inset),
        };
        let dst = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: h,
        };
        unsafe {
            self.d2d.SetTarget(zoom);
            self.d2d.BeginDraw();
            self.d2d.DrawBitmap(
                source,
                Some(&dst as *const _),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&src as *const _),
                None,
            );
        }
        unsafe { self.d2d.EndDraw(None, None) }
            .map_err(|e| format!("zoom draw failed: {e:?}"))?;
        Ok(())
    }

    fn update_local_tint(&self, pixels: &[u8], w: u32, h: u32, material: &Material) -> Result<(), String> {
        let target = backdrop_grid(pixels, w as usize, h as usize, material.wash());
        let mut grid = self.tint_grid.borrow_mut();
        let smoothed = grid.get_or_insert_with(|| target.clone());
        for (cell, next) in smoothed.iter_mut().zip(target) {
            for channel in 0..4 { cell[channel] += (next[channel] - cell[channel]) * LUMA_EMA; }
        }
        let bytes: Vec<u8> = smoothed.iter().flat_map(|c| {
            let a = c[3].clamp(0.0, 1.0);
            [c[2] * a, c[1] * a, c[0] * a, a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        }).collect();
        if let Some(bitmap) = &self.local_tint {
            unsafe { bitmap.CopyFromMemory(None, bytes.as_ptr() as *const _, 16) }
                .map_err(|e| format!("local tint upload: {e:?}"))?;
        }
        Ok(())
    }

    /// Switch material. Takes effect on the next presented frame; nothing in
    /// the lens graph is rebuilt, because the acrylic look is carried entirely
    /// by the shader constants.
    fn set_material(&self, material: PanelMaterial) {
        self.material.set(material);
    }

    /// Lens strength: 0 is flat, 1 is resting curvature. Small overshoot
    /// survives the clamp. Each RGB branch gets its own dispersion scale.
    fn set_bend(&self, bend: f32) {
        let range = lens_range(self.panel_w, self.panel_h, self.scale as f32);
        for (lens, scale) in [&self.red_displace, &self.displace, &self.blue_displace]
            .iter().zip(dispersion_scales(bend, range)) {
            let _ = set_float(lens, D2D1_DISPLACEMENTMAP_PROP_SCALE.0, scale);
        }
    }

    /// The solid fill `PanelMaterial::Opaque` paints, from a GDI colour
    /// (`0x00BBGGRR`). Premultiplied, so a solid strip is `colour` at alpha 1.
    fn set_solid(&self, colour: u32) {
        let b = (colour & 0xff) as f32 / 255.0;
        let g = ((colour >> 8) & 0xff) as f32 / 255.0;
        let r = ((colour >> 16) & 0xff) as f32 / 255.0;
        self.solid.set([r, g, b, 1.0]);
    }

    /// Wash colour + alpha over the refracted backdrop.
    fn set_tint(&self, wash: (f32, f32, f32, f32)) {
        self.wash.set(wash);
        let (r, g, b, a) = wash;
        unsafe {
            self.tint_brush.SetColor(&D2D1_COLOR_F {
                r,
                g,
                b,
                a: a.clamp(0.0, 1.0),
            });
        }
    }

    /// Draw the effect into the current backbuffer and present it. The
    /// target rebinds every frame: bitblt-model buffers rotate.
    fn render_frame(&self) -> Result<(), String> {
        if let Some(ps) = &self.glass_ps {
            self.present_shader(ps)?;
            return Ok(());
        }
        let texture: ID3D11Texture2D = unsafe {
            self.presenter.swapchain
                .GetBuffer(0)
                .map_err(|e| format!("swapchain GetBuffer failed: {e:?}"))?
        };
        let surface: IDXGISurface = texture
            .cast()
            .map_err(|e| format!("QI IDXGISurface failed: {e:?}"))?;
        // Reuse the wrapper for this buffer if it is already cached; the
        // buffer is the same texture until the swapchain is resized.
        let key = texture.as_raw() as usize;
        let target = {
            let mut targets = self.targets.borrow_mut();
            match targets.iter().find(|(k, _)| *k == key) {
                Some((_, cached)) => cached.clone(),
                None => {
                    let created: ID2D1Bitmap1 = unsafe {
                        self.d2d
                            .CreateBitmapFromDxgiSurface(
                                &surface,
                                Some(&target_props() as *const _),
                            )
                            .map_err(|e| format!("target bind failed: {e:?}"))?
                    };
                    targets.push((key, created.clone()));
                    created
                }
            }
        };
        self.draw_frame(&target)?;
        // Keep the newest desktop frame flowing. In a composed window,
        // Present(0) avoids the extra vblank wait that was throttling the
        // glass to ~20 FPS when the desktop was also presenting video.
        self.presenter.present()?;
        Ok(())
    }

    /// Draw the panel with the shader material and present it.
    ///
    /// Unlike the effect graph this makes no bitmaps and composites nothing: it
    /// copies the crop into the frost pyramid and runs one pass over the whole
    /// buffer, so the silhouette is per-pixel and the corner cannot step.
    fn present_shader(&self, ps: &glass_ps::GlassPs) -> Result<(), String> {
        let source = self
            .source_tex
            .as_ref()
            .ok_or("no source texture for the shader path")?;
        let texture: ID3D11Texture2D = unsafe {
            self.presenter.swapchain
                .GetBuffer(0)
                .map_err(|e| format!("swapchain GetBuffer failed: {e:?}"))?
        };
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        unsafe {
            self.device.CreateRenderTargetView(&texture, None, Some(&mut rtv as *mut _))
        }
        .map_err(|e| format!("shader target failed: {e:?}"))?;
        let rtv = rtv.ok_or("shader target came back empty")?;
        let (r, g, b, a) = self.wash.get();
        let look = match self.material.get() {
            // A strip has no room for a panel-sized rim. The band is a fraction of
            // the short side and the panel's short side is 417 px, so its ~12 px
            // band never touches text; at 30 px the same rule put 21 of the strip's
            // 30 px inside the bend, and the strip's own text came out smeared at
            // the rim. Radius 0 is this surface's own signal that it is a strip.
            PanelMaterial::Lens if self.corner_radius == 0.0 => {
                glass_ps::Look::bar([r, g, b, a])
            }
            PanelMaterial::Lens => glass_ps::Look::clear([r, g, b, a]),
            // Acrylic carries more tint than the lens does: with the bend and
            // the rim gone there is nothing else holding the rows off the
            // backdrop, and the taskbar look this is asked for is a visibly
            // tinted sheet. The lens band (TINT_MIN_ALPHA..TINT_MAX_ALPHA) is
            // left exactly as it is for glass.
            PanelMaterial::Acrylic => glass_ps::Look::acrylic([
                r,
                g,
                b,
                ACRYLIC_WASH_LIFT + a * ACRYLIC_WASH_GAIN,
            ]),
            // Opaque modes are a material, not the page's job: the pane is the only
            // painter WebView2 cannot hide under us. `Look::solid` carries the strip's
            // own colour at full alpha with every optic term zero, so the fragment is
            // a flat fill with the same silhouette and the same present path.
            PanelMaterial::Opaque => glass_ps::Look::solid(self.solid.get()),
        };
        ps.draw(
            source,
            (
                self.panel_w + BLUR_PAD * 2,
                self.panel_h + BLUR_PAD * 2,
            ),
            (self.width, self.height),
            (self.panel_w, self.panel_h),
            SHADOW_MARGIN,
            BLUR_PAD,
            self.corner_radius,
            self.scale as f32,
            &look,
            &rtv,
        )?;
        ps.unbind();
        self.presenter.present()?;
        Ok(())
    }

    /// Draw the whole material into `target`. `render_frame` passes the
    /// swapchain buffer; a probe passes a CPU-readable bitmap, which is the
    /// only way to see the glass: the live window is excluded from capture.
    fn draw_frame(&self, target: &ID2D1Bitmap1) -> Result<(), String> {
        // Transmission and reflection, already blended by Fresnel weight.
        let displace = &self.reflect_blend;
        unsafe {
            self.d2d.SetTarget(target);
            self.d2d.BeginDraw();
            // Composition swapchain carries premultiplied alpha: start from
            // fully transparent so the mask below owns the silhouette.
            self.d2d.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            let origin = Vector2 {
                X: SHADOW_MARGIN as f32,
                Y: SHADOW_MARGIN as f32,
            };
            let source_rect = D2D_RECT_F {
                left: BLUR_PAD as f32,
                top: BLUR_PAD as f32,
                right: (BLUR_PAD + self.panel_w) as f32,
                bottom: (BLUR_PAD + self.panel_h) as f32,
            };
            self.d2d.DrawImage(
                &effect_output(displace)?,
                Some(&origin as *const _),
                Some(&source_rect as *const _),
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            let panel = D2D_RECT_F {
                left: origin.X,
                top: origin.Y,
                right: origin.X + self.panel_w as f32,
                bottom: origin.Y + self.panel_h as f32,
            };
            self.d2d
                .FillRectangle(&panel as *const _, &self.tint_brush);
            if let Some(local) = &self.local_tint {
                self.d2d.DrawBitmap(local, Some(&panel), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
            if let Some(depth) = &self.depth_grain {
                self.d2d.DrawBitmap(depth, Some(&panel), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
            let (lx, ly, focused) = self.light_direction.get();
            // Ambient-dominant: every edge keeps a strong base so all four
            // corners match; the pointer adds a mild directional bias.
            let bias = [
                (-lx).clamp(0.0, 1.0),
                lx.clamp(0.0, 1.0),
                (-ly).clamp(0.0, 1.0),
                ly.clamp(0.0, 1.0),
            ];
            // One thin highlight, on the side the light is on: a real surface
            // has exactly one sharp reflection of the source. The rim itself is
            // no longer painted - it is the reflected view inside the effect
            // graph, which is a picture of the surroundings rather than light.
            if !self.speculars.is_empty() {
                for (spec, bias) in self.speculars.iter().zip(bias) {
                    let weight = bias * bias;
                    let opacity = weight * if focused { 0.85 } else { 0.3 };
                    if opacity <= 0.02 {
                        continue;
                    }
                    self.d2d.DrawBitmap(spec, Some(&panel), opacity, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                }
            }
            if let Some(mask) = &self.mask {
                let image: ID2D1Image = mask
                    .cast()
                    .map_err(|e| format!("mask as image failed: {e:?}"))?;
                self.d2d.DrawImage(
                    &image,
                    Some(&origin as *const _),
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_DESTINATION_IN,
                );
            }
            // Outside the panel only: the bitmap clears the panel interior,
            // and drawing after the mask keeps it off the material.
            if let Some(shadow) = &self.shadow {
                self.d2d.DrawBitmap(
                    shadow,
                    None,
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
            self.d2d
                .EndDraw(None, None)
                .map_err(|e| format!("EndDraw failed: {e:?}"))?;
        }
        Ok(())
    }

    /// Grow the buffers (DPI/scale change only). Steady-state panel
    /// resizes never come here — content rebuilds in place instead.
    fn resize_buffers(&mut self, width: u32, height: u32) -> Result<(), String> {
        // D2D retains the last target even after render_frame's local bitmap
        // is dropped. Detach it before ResizeBuffers or DXGI sees a live
        // backbuffer reference and rejects the resize. The cached wrappers
        // point at the buffers being replaced, so they go too.
        unsafe { self.d2d.SetTarget(None) };
        self.targets.borrow_mut().clear();
        let result = self.presenter.resize(width, height);
        match result {
            Ok(()) => {
                self.width = width;
                self.height = height;
                self.rebuild_content()
            }
            Err(error) => Err(format!("ResizeBuffers failed: {error:?}")),
        }
    }
}

fn d2d_setup(d3d: &ID3D11Device) -> Result<ID2D1DeviceContext, String> {
    let factory: ID2D1Factory = unsafe {
        D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| format!("D2D1CreateFactory failed: {e:?}"))?
    };
    let dxgi: IDXGIDevice = d3d
        .cast()
        .map_err(|e| format!("QI IDXGIDevice failed: {e:?}"))?;
    // CreateDevice lives on ID2D1Factory1+, not the base factory.
    let factory1: ID2D1Factory1 = factory
        .cast()
        .map_err(|e| format!("QI ID2D1Factory1 failed: {e:?}"))?;
    let device: ID2D1Device = unsafe {
        factory1
            .CreateDevice(&dxgi)
            .map_err(|e| format!("ID2D1Factory::CreateDevice failed: {e:?}"))?
    };
    let d2d: ID2D1DeviceContext = unsafe {
        device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| format!("CreateDeviceContext failed: {e:?}"))?
    };
    // DIPs == px everywhere: bitmaps carry 96 DPI and DrawImage maps 1:1.
    unsafe {
        d2d.SetDpi(96.0, 96.0);
    }
    Ok(d2d)
}

fn bitmap_props(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    bitmap_props_with_alpha(options, D2D1_ALPHA_MODE_PREMULTIPLIED)
}

/// Composition swapchain backbuffers carry premultiplied alpha, so the
/// target declares PREMULTIPLIED and our rounded mask can punch the
/// silhouette into the alpha channel. CANNOT_DRAW is required for
/// swapchain-bound targets.
fn target_props() -> D2D1_BITMAP_PROPERTIES1 {
    bitmap_props_with_alpha(
        D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        D2D1_ALPHA_MODE_PREMULTIPLIED,
    )
}

fn bitmap_props_with_alpha(
    options: D2D1_BITMAP_OPTIONS,
    alpha: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE,
) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: alpha,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        colorContext: std::mem::ManuallyDrop::new(None),
    }
}

/// Create one BGRA texture for the capture/render path.
fn frame_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    usage: D3D11_USAGE,
    bind: u32,
    cpu: u32,
) -> Result<ID3D11Texture2D, String> {
    unsafe {
        let mut texture: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: usage,
                    BindFlags: bind,
                    CPUAccessFlags: cpu,
                    MiscFlags: 0,
                },
                None,
                Some(&mut texture as *mut _),
            )
            .map_err(|e| format!("texture {width}x{height} failed: {e:?}"))?;
        texture.ok_or_else(|| "texture came back empty".to_string())
    }
}

/// Output image of an effect. Effects derive from ID2D1Properties, not
/// ID2D1Image, so chaining and drawing go through GetOutput.
fn effect_output(effect: &ID2D1Effect) -> Result<ID2D1Image, String> {
    unsafe {
        effect
            .GetOutput()
            .map_err(|e| format!("effect GetOutput failed: {e:?}"))
    }
}

fn create_effect(d2d: &ID2D1DeviceContext, id: &windows::core::GUID) -> Result<ID2D1Effect, String> {
    unsafe { d2d.CreateEffect(id as *const _) }.map_err(|e| format!("glass effect {id:?}: {e:?}"))
}

fn set_float(effect: &ID2D1Effect, property: i32, value: f32) -> Result<(), String> {
    unsafe { effect.SetValue(property as u32, D2D1_PROPERTY_TYPE_FLOAT, &value.to_ne_bytes()) }
        .map_err(|e| format!("glass property {property}: {e:?}"))
}

/// D2D's default Gaussian is three box passes, which leaves a slightly
/// boxy/blocky falloff (it reads murky on a large radius). Quality runs true
/// Gaussian passes instead and costs a little more GPU time on a small pane.
fn set_blur_quality(effect: &ID2D1Effect) -> Result<(), String> {
    let quality: u32 = 2; // D2D1_GAUSSIANBLUR_OPTIMIZATION_QUALITY
    unsafe {
        effect.SetValue(
            D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
            D2D1_PROPERTY_TYPE_ENUM,
            &quality.to_ne_bytes(),
        )
    }
    .map_err(|e| format!("glass blur quality: {e:?}"))
}

fn set_color_matrix(effect: &ID2D1Effect, matrix: &[f32; 20]) -> Result<(), String> {
    let bytes: Vec<u8> = matrix.iter().flat_map(|v| v.to_ne_bytes()).collect();
    unsafe { effect.SetValue(D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32, D2D1_PROPERTY_TYPE_MATRIX_5X4, &bytes) }
        .map_err(|e| format!("glass color matrix: {e:?}"))
}

fn displacement_effect(d2d: &ID2D1DeviceContext) -> Result<ID2D1Effect, String> {
    let effect = create_effect(d2d, &CLSID_D2D1DisplacementMap)?;
    for (property, channel) in [
        (D2D1_DISPLACEMENTMAP_PROP_X_CHANNEL_SELECT, D2D1_CHANNEL_SELECTOR_R),
        (D2D1_DISPLACEMENTMAP_PROP_Y_CHANNEL_SELECT, D2D1_CHANNEL_SELECTOR_G),
    ] {
        unsafe { effect.SetValue(property.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &channel.0.to_ne_bytes()) }
            .map_err(|e| format!("lens channel: {e:?}"))?;
    }
    Ok(effect)
}

fn saturation_matrix(amount: f32) -> [f32; 20] {
    let mut matrix = [0.0; 20];
    for (input, weight) in [0.2126, 0.7152, 0.0722].iter().enumerate() {
        for output in 0..3 {
            matrix[input * 4 + output] = weight * (1.0 - amount)
                + if input == output { amount } else { 0.0 };
        }
    }
    matrix[15] = 1.0;
    matrix
}

fn dispersion_scales(bend: f32, range: f32) -> [f32; 3] {
    let scale = bend_scale(range) * bend.clamp(0.0, 1.12);
    [scale * (1.0 + ABERRATION), scale, scale * (1.0 - ABERRATION)]
}

/// Share of the wide frost over the pane. One value everywhere: a ramp made a
/// short pane's middle blurrier than its ends, which read as a strip across it.
///
/// At 0.10 it softened a blur that was itself zero, so the pane showed the raw
/// desktop. A frosted pane needs most of the wide blur, and the rim keeps its
/// own sharper pass (`RIM_BLUR_STDDEV`) on top, which is why this stops short of
/// 1.0: at full frost the bent edge lost the detail the bend is visible in.
///
/// 0.2, not 0.5: the frost is a small share of a small blur now. Glass bends
/// the image, it does not sand it down - the material reads as glass because
/// the desktop is still recognisable behind it.
const FROST: f32 = 0.15;

/// Height profile of the rim: a squircle. Vertical at the edge (t = 0), flat on
/// top (t = 1). `1 - (1-t)^4` written without the cancellation.
fn height_profile(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (t * (4.0 - t * (6.0 - t * (4.0 - t)))).max(0.0).powf(0.25)
}

/// Shift of the read position at a rim depth, logical px: the slope of the
/// profile taken as an incidence angle and bent through the pane by Snell's
/// law. This is what makes the band read as bending glass. The read is placed
/// OUTWARD (`+n * shift`), so the rim shows the surrounding desktop wrapped
/// around the curve, and it is monotone by construction: the shift only falls
/// as the depth grows, so the sampled position only ever moves outward.
fn rim_shift(t: f32, band: f32, thickness: f32) -> f32 {
    if t >= 1.0 {
        return 0.0;
    }
    let t0 = t.max(0.001); // keeps the very edge finite
    let t1 = (t0 + 0.001).min(1.0);
    let slope = (height_profile(t1) - height_profile(t0)) / 0.001 * thickness / band;
    let incidence = slope.atan();
    let refracted = (incidence.sin() / IOR).clamp(-1.0, 1.0).asin();
    thickness * (incidence - refracted).tan()
}

/// Squeezes the shift into the band the map can carry. Clamping does that with
/// a `min`, which leaves the outermost few px an unbent, translated copy of the
/// desktop and then jumps the stretch from 1x to ~6x where the cap engages - a
/// hard line parallel to the border. `tanh` bends the excess away instead, so
/// the stretch ramps up smoothly; its peak is 0.94 of the band, which still fits
/// the range the map encodes.
fn soft_cap(shift: f32, band: f32) -> f32 {
    band * (shift / band.max(0.001)).tanh()
}

/// Rounded-rectangle signed-distance field with a circular corner arc.
/// Returns approximate inward distance and outward unit normal. The same
/// circle is sampled for the GDI region and the CSS polygon, so the
/// refracted bevel, native cut and page clip share one silhouette.
fn lens_profile(x: f32, y: f32, w: f32, h: f32, radius: f32) -> (f32, f32, f32) {
    let px = x - w * 0.5;
    let py = y - h * 0.5;
    let radius = radius.min(w * 0.5).min(h * 0.5);
    // Never more than half the pane, so the two corners cannot cross even when
    // the radius asked for is larger than a short side can carry.
    let extent = corner_extent(radius).min(w * 0.5).min(h * 0.5);
    let qx = px.abs() - (w * 0.5 - extent);
    let qy = py.abs() - (h * 0.5 - extent);
    if qx > 0.0 && qy > 0.0 {
        // Circular corner: the distance to its centre is the distance to the
        // boundary, and the normal is the radius direction. Shape and bevel
        // direction come out of one function here, the way the reference
        // implementation drives both from one distance field.
        let length = qx.hypot(qy).max(0.00001);
        (
            extent - length,
            qx / length * px.signum(),
            qy / length * py.signum(),
        )
    } else if qx > qy {
        (extent - qx, px.signum(), 0.0)
    } else {
        (extent - qy, 0.0, py.signum())
    }
}

fn surface_layers(w: usize, h: usize, scale: f32, radius: f32) -> Vec<Vec<u8>> {
    let band = bezel_band(w.min(h) as f32 / scale);
    // Depth from the true outline, direction from a box rounder than it: the
    // outline's own normal jumps to the nearest edge a few px inside a corner,
    // and a highlight laid on that normal shows a 45 degree seam in the corners
    // the light does not face. Same split the displacement maps use.
    let r_true = radius * scale;
    // Direction shares the true outline: with a real radius the rounder box keeps
    // the bend from fanning at the corners, but on a square surface (radius 0) a
    // rounded direction box tapered the rim a few px short of each end - the
    // bottom line stopped before the corner. Straight normals carry it to the end.
    let r_dir = if r_true > 0.0 { (band * scale).max(r_true) } else { 0.0 };
    // Layers 0..4 are the specular highlights, one per edge; 4 is grain and
    // inner shade. There is no rim light here any more: the rim is the
    // reflected view the effect graph blends in, so nothing white is painted
    // over the image to stand in for it.
    let mut layers = vec![Vec::with_capacity(w * h * 4); 5];
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (depth, _, _) = lens_profile(px, py, w as f32, h as f32, r_true);
            let (_, nx, ny) = lens_profile(px, py, w as f32, h as f32, r_dir);
            let depth = depth / scale;
            // Uniform along each edge: directional variation is applied once
            // per frame from the pointer light, so all four corners read the
            // same brightness instead of two lit diagonals.
            let weights = [(-nx).max(0.0), nx.max(0.0), (-ny).max(0.0), ny.max(0.0)];
            let along = [
                x as f32 / w.max(1) as f32,
                1.0 - x as f32 / w.max(1) as f32,
                y as f32 / h.max(1) as f32,
                1.0 - y as f32 / h.max(1) as f32,
            ];
            for (index, facing) in weights.into_iter().enumerate() {
                let streak = specular_streak(depth, along[index], band) * facing;
                let spec = (streak * 255.0).clamp(0.0, 255.0) as u8;
                layers[index].extend_from_slice(&[spec, spec, spec, spec]);
            }
            // Fixed zero-mean grain: no shimmer, less than one 8-bit level
            // of average modulation. Inner bottom/right shade adds depth.
            let mut hash = (x as u32).wrapping_mul(0x9e3779b9) ^ (y as u32).wrapping_mul(0x85ebca6b);
            hash ^= hash >> 16;
            hash = hash.wrapping_mul(0x7feb352d);
            hash ^= hash >> 15;
            let white = hash & 1 != 0;
            let shade = if depth < band {
                ((nx + ny).max(0.0) * (-depth.max(0.0) / 6.0).exp() * 0.09 * 255.0) as u8
            } else { 0 };
            // ~1.6% of a level: the dither band is 2-3% on the material it
            // imitates, and one level out of 255 was below what a monitor can
            // show, so it only ever broke up banding by accident.
            let alpha = shade.saturating_add(4);
            let color = if white { 1 } else { 0 };
            layers[4].extend_from_slice(&[color, color, color, alpha]);
        }
    }
    layers
}

/// Sampling map for the reflected view: what the band shows instead of the
/// desktop straight behind it.
///
/// A pane's edge is a mirror at grazing incidence, so the rim does not show a
/// brighter version of the middle - it shows the world *around* the pane,
/// folded over the curve. Vectors here point outward, at full strength on the
/// border and to nothing at the band's end: that is what squeezes the
/// surroundings into the band instead of continuing the backdrop across it, and
/// it is the reason a real pane looks like an object floating over the desktop
/// rather than a tinted rectangle lying on it.
///
/// The wrap term slides the vectors toward the corners, so the environment
/// arrives around the body instead of only straight across each edge.
///
/// Encoded like the lens map: B unused, G is the Y offset, R the X offset, 128
/// is no shift, 255 is opaque.
fn reflect_bytes(w: usize, h: usize, scale: f32, radius: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    let (pw, ph) = (w as f32, h as f32);
    let (half_w, half_h) = (pw * 0.5, ph * 0.5);
    let band = bezel_band(pw.min(ph) / scale) * scale;
    let r_true = (radius * scale).min(half_w).min(half_h);
    // Direction comes from a box rounder than the outline: the outline's own
    // normal jumps to the nearest edge a few px inside a corner, which fans the
    // band apart there. Square (radius 0): straight normals, so the rim reaches
    // the corner instead of stopping a couple px short.
    let r_dir = if r_true > 0.0 { band.max(r_true).min(half_w).min(half_h) } else { 0.0 };
    for y in 0..h {
        let py = y as f32 + 0.5;
        for x in 0..w {
            let px = x as f32 + 0.5;
            let (depth, _, _) = lens_profile(px, py, pw, ph, r_true);
            let t = (depth / band).clamp(0.0, 1.0);
            if t >= 1.0 {
                out.extend_from_slice(&[0, 128, 128, 255]);
                continue;
            }
            let (_, nx, ny) = lens_profile(px, py, pw, ph, r_dir);
            let taper = corner_taper(nx, ny);
            // Convicted to the outer share of the band, and falling as a fourth
            // power: the squeeze has to be near the border to read as an edge,
            // and a linear ramp spread it over the whole 33-56 px band, which
            // looks like fog rather than glass.
            let t = (t / REFLECT_NARROW).clamp(0.0, 1.0);
            let fell = 1.0 - t;
            let strength = fell * fell * fell * fell * taper;
            let ux = (px - half_w) / half_w;
            let uy = (py - half_h) / half_h;
            let mut vx = nx + REFLECT_WRAP * ux * ny.abs();
            let mut vy = ny + REFLECT_WRAP * uy * nx.abs();
            // One band is the furthest any read reaches, so the corners cannot
            // gather past the pane's own surroundings.
            let len = (vx * vx + vy * vy).sqrt();
            if len > 1.0 {
                vx /= len;
                vy /= len;
            }
            let (vx, vy) = (vx * strength, vy * strength);
            out.extend_from_slice(&[
                0,
                (128.0 + vy * 127.0).round().clamp(0.0, 255.0) as u8,
                (128.0 + vx * 127.0).round().clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
    }
    out
}

/// Weight of the reflected view: the Fresnel term, as an alpha mask for the
/// blend. Strong on the border, gone before the band's inner end, so the
/// reflection wraps the rim and never lands on the text.
fn reflection_mask_bytes_for(w: usize, h: usize, scale: f32) -> Vec<u8> {
    let band = bezel_band(w.min(h) as f32 / scale);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (depth, _, _) = lens_profile(
                x as f32 + 0.5,
                y as f32 + 0.5,
                w as f32,
                h as f32,
                CORNER_RADIUS * scale,
            );
            let weight = fresnel_band(depth / scale, band) * REFLECT_MAX;
            let value = (weight * 255.0).round().clamp(0.0, 255.0) as u8;
            out.extend_from_slice(&[value, value, value, value]);
        }
    }
    out
}

/// Fresnel share of the pane: how much of the surrounding world its edge
/// reflects instead of transmitting.
///
/// Light hitting a surface at a grazing angle reflects almost entirely; light
/// coming straight through passes. A pane's outer band is exactly where the
/// surface turns away from the eye, so the rim is a mirror and the middle is a
/// window - which is the whole reason glass reads as a body with thickness.
/// `(1 - cos)^3` is the shape the reference material evaluates per pixel; here
/// `cos` is replaced by the normalised depth into the band, so the mirror takes
/// over only in the last stretch of the rim and never tinting the interior.
fn fresnel_band(depth: f32, band: f32) -> f32 {
    let band = band.max(1e-3);
    if depth >= band {
        return 0.0;
    }
    let t = (depth / band).clamp(0.0, 1.0);
    (1.0 - t) * (1.0 - t) * (1.0 - t)
}

/// The specular highlight: light reflected off the curved edge, sitting on the
/// border itself rather than spread across the band.
///
/// `depth` is distance from that edge in px, `along` is the position across the
/// edge (0..1), `band` sizes the highlight. It is a narrow line whose brightness
/// fades toward both corners, so a lit edge reads as a spot of light travelling
/// around the body as the pointer moves, not as an outlined rectangle.
fn specular_streak(depth: f32, along: f32, band: f32) -> f32 {
    if depth < 0.0 {
        return 0.0;
    }
    // Width in px, like the hairline it is: scaling it with the band turned a
    // short pane's highlight into a second glow.
    // About 1.2 px of sigma. The reference pane's rim is a few device px at any
    // size, and at 2 px sigma this read as a soft spot smeared around the body.
    let width = (band * 0.02).clamp(0.8, 1.5);
    let line = (-(depth / width).powi(2)).exp();
    let centre = 1.0 - (2.0 * along.clamp(0.0, 1.0) - 1.0).abs();
    line * centre.powf(0.55)
}

fn backdrop_grid(pixels: &[u8], w: usize, h: usize, wash: (f32, f32, f32, f32)) -> Vec<[f32; 4]> {
    let mut grid = vec![[0.0; 4]; 16];
    if w == 0 || h == 0 || pixels.len() != w * h * 4 { return grid; }
    for gy in 0..4 {
        for gx in 0..4 {
            let mut rgb = [0.0; 3];
            let mut count = 0.0;
            // Statistics arrive as a 16x16 GPU downsample, so one cell is
            // 4x4 pixels: average all of them. (The old step of 8 sampled
            // a single corner of each cell.)
            for y in gy * h / 4..(gy + 1) * h / 4 {
                for x in gx * w / 4..(gx + 1) * w / 4 {
                    let i = (y * w + x) * 4;
                    for c in 0..3 { rgb[c] += pixels[i + 2 - c] as f32 / 255.0; }
                    count += 1.0;
                }
            }
            if count == 0.0 { continue; }
            for c in &mut rgb { *c /= count; }
            let luma = rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722;
            // Follow the continuous wash, not the discrete page palette.
            let base = [wash.0, wash.1, wash.2];
            let polarity = (base[0] + base[1] + base[2]) / 3.0;
            let conflict = luma * (1.0 - polarity) + (1.0 - luma) * polarity;
            grid[gy * 4 + gx] = [
                (base[0] + (rgb[0] - luma) * 0.18).clamp(0.0, 1.0),
                (base[1] + (rgb[1] - luma) * 0.18).clamp(0.0, 1.0),
                (base[2] + (rgb[2] - luma) * 0.18).clamp(0.0, 1.0),
                0.008 + conflict * 0.035,
            ];
        }
    }
    grid
}

/// Rounded convex-rim displacement map: neutral gray center, bevel
/// channels bend samples inward (Source[p + Amount·(channel − 0.5)]).
#[cfg(test)]
fn bezel_bytes(w: usize, h: usize) -> Vec<u8> {
    bezel_bytes_scaled(w, h, 1.0, CORNER_RADIUS)
}

fn bezel_bytes_scaled(w: usize, h: usize, scale: f32, radius: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    let (width, height) = (w as f32, h as f32);
    let (half_w, half_h) = (width * 0.5, height * 0.5);
    let band_logical = bezel_band(w.min(h) as f32 / scale);
    let band = band_logical * scale;
    let thickness = band_logical * RIM_THICKNESS;
    // The one 8-bit range the map can carry: the widest shift it can hold.
    let range = band_logical;
    let r_true = (radius * scale).min(half_w).min(half_h);
    // The bend's DEPTH comes from the true outline, so the band hugs the real
    // corner. Its DIRECTION comes from a box rounder than that outline: the
    // outline's own normal jumps to the nearest edge a few px inside a corner,
    // which folds a band this wide into a fan. Square (radius 0): no rounder box,
    // so the edge line reaches the corner instead of fading before it.
    let r_dir = if r_true > 0.0 { band.max(r_true).min(half_w).min(half_h) } else { 0.0 };
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (depth, _, _) = lens_profile(px, py, width, height, r_true);
            let (_, nx, ny) = lens_profile(px, py, width, height, r_dir);
            let depth = depth / scale;
            let t = (depth / band_logical).clamp(0.0, 1.0);
            // Rim read, in logical px, then encoded over the map's range. By
            // the band's end the read is 1:1 with the middle.
            //
            // A corner reaches less far, not more shallowly: the taper scales
            // the read, so the band keeps the sides' shape and depth there.
            let taper = corner_taper(nx, ny);
            let (radial_x, radial_y) = if SAMPLE_OUTWARD {
                // OUTWARD: the rim shows the desktop wrapped around the curve,
                // which is what makes it read as raised glass. Monotone because
                // the shift only falls with depth, so the read only moves
                // further out, and one band is the furthest it reads.
                let shift = soft_cap(rim_shift(t, band_logical, thickness), band_logical) * taper;
                (nx * shift, ny * shift)
            } else {
                // INWARD: the band shows the pane's own backdrop, taken from
                // just inside it and stretched toward the edge - a lens over
                // its own content, nothing read from beside the pane. The pull
                // has to vanish at the band's end and stay monotone, or the
                // band folds into a mirror of the middle; `RIM_PULL` is capped
                // for exactly that.
                let falloff = (1.0 - t).powi(RIM_FALLOFF);
                let pull = RIM_PULL * band_logical * falloff * taper;
                (-nx * pull, -ny * pull)
            };
            // Turbulence: the bend is wobbled across the band and swung along
            // the border, so the rim reads as poured glass rather than a
            // generated gradient. It fades with the pull, so the band's end and
            // the flat middle are untouched.
            let turb = rim_turbulence(px - half_w, py - half_h) * (1.0 - t);
            let (mut radial_x, mut radial_y) = (radial_x, radial_y);
            radial_x *= 1.0 + RIM_TURBULENCE * turb;
            radial_y *= 1.0 + RIM_TURBULENCE * turb;
            // The swing reuses the fan's own directions, so the wobble travels
            // along the border the same way the fan does and stays mirror-
            // symmetric with it.
            let swing = RIM_TURBULENCE_TANGENT * band_logical * turb;
            radial_x += swing * (px - half_w) / half_w * ny.abs();
            radial_y += swing * (py - half_h) / half_h * nx.abs();
            // Middle zoom is not here: it is a source-space scale drawn per
            // frame, so no lens animation can move it.
            // Fan: what the radial read gathers is also carried along the
            // border rather than only straight across it. The slide points away
            // from the edge's midpoint, so the two halves of an edge travel
            // toward their own corner and the corner resolves both.
            let fan = RIM_SWIRL * band_logical * (1.0 - t) * (1.0 - t);
            let ux = (px - half_w) / half_w;
            let uy = (py - half_h) / half_h;
            let mut vx = radial_x + fan * ux * ny.abs();
            let mut vy = radial_y + fan * uy * nx.abs();
            // The components can line up at a corner; keep the read inside one
            // band, which is what `range` encodes.
            let len = (vx * vx + vy * vy).sqrt();
            if len > band_logical {
                let k = band_logical / len;
                vx *= k;
                vy *= k;
            }
            let dx = vx / range;
            let dy = vy / range;
            let r = (128.0 + dx * 127.0).round().clamp(0.0, 255.0) as u8;
            let g = (128.0 + dy * 127.0).round().clamp(0.0, 255.0) as u8;
            let scatter = (FROST * 255.0).round() as u8;
            out.extend_from_slice(&[scatter, g, r, 255]);
        }
    }
    out
}

/// Same sampled continuous corner feeds the window region and the CSS polygon.
/// Offsets are logical pixels from each corner; no independent CSS radius.
///
/// The curve is the circular arc `lens_profile` describes: at angle `a` the
/// boundary point is `(r - r cos a, r - r sin a)`, i.e. each sample is `r`
/// along the corner's own bisector. The polygon sags below the true arc by
/// `r (1 - cos(45/24 deg))`, which at 48 samples is 0.006 px on an 8 px corner
/// and 0.011 px on the 16 px one - measured, not assumed, because a polygon is
/// the obvious suspect for a stepped corner and here it is not the culprit.
fn corner_offsets() -> Vec<(f32, f32)> {
    const SAMPLES: u32 = 48;
    let extent = corner_extent(CORNER_RADIUS as f32);
    (0..=SAMPLES).map(|i| {
        let angle = i as f32 / SAMPLES as f32 * std::f32::consts::FRAC_PI_2;
        let (sin, cos) = angle.sin_cos();
        // The same circular arc `lens_profile` describes, so the page's clip and
        // the material's silhouette are one curve.
        (extent - extent * cos, extent - extent * sin)
    }).collect()
}

pub(crate) fn lens_clip_css() -> String {
    let offsets = corner_offsets();
    let mut points = Vec::new();
    for corner in 0..4 {
        for &(x, y) in &offsets {
            points.push(match corner {
                0 => format!("{x:.3}px {y:.3}px"),
                1 => format!("calc(100% - {y:.3}px) {x:.3}px"),
                2 => format!("calc(100% - {x:.3}px) calc(100% - {y:.3}px)"),
                _ => format!("{y:.3}px calc(100% - {x:.3}px)"),
            });
        }
    }
    format!("polygon({})", points.join(","))
}

/// Panel-sized premultiplied alpha mask for the rounded silhouette.
///
/// The coverage is `saturate(depth + 0.5)`: a ramp exactly one device pixel
/// wide, centred on the contour, from the SAME `lens_profile` the bevel, the
/// rim and the reflection are placed with. Nothing here is sampled, polygonised
/// or snapped to a whole pixel, so the corner stays a curve at any radius - the
/// alternative (a window region, or the system's own rounding) is a hard,
/// one-bit edge and is what made a larger corner look stepped.
fn rounded_mask(w: u32, h: u32, scale: f32, radius_logical: f32) -> Vec<u8> {
    let (fw, fh) = (w as f32, h as f32);
    let radius = radius_logical * scale;
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let (depth, _, _) = lens_profile(x as f32 + 0.5, y as f32 + 0.5, fw, fh, radius);
            let coverage = (depth + 0.5).clamp(0.0, 1.0);
            let a = (coverage * 255.0).round() as u8;
            let i = (y as usize * w as usize + x as usize) * 4;
            out[i..i + 4].copy_from_slice(&[a, a, a, a]);
        }
    }
    out
}

/// Contact shadow: premultiplied black, analytic rounded-rect falloff,
/// panel interior cleared so the material is never darkened. `w`/`h` cover
/// the panel plus `margin` on every side, the panel box starts at
/// `(margin, margin)`, and the falloff is centred on it — no offset, so the
/// pane reads as sitting on the desktop rather than lit from one side.
fn shadow_bytes(
    w: usize,
    h: usize,
    panel_w: usize,
    panel_h: usize,
    margin: usize,
    scale: f32,
    radius_logical: f32,
) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    if panel_w == 0 || panel_h == 0 || margin == 0 {
        return out;
    }
    let radius = (radius_logical * scale)
        .min(panel_w as f32 * 0.5)
        .min(panel_h as f32 * 0.5)
        .max(0.0);
    // Signed distance to the panel's own silhouette, positive outside, from
    // the same function the mask and the bevel use. The shadow used to test a
    // plain circular corner while the pane cut a squircle one: the two curves
    // cross inside the corner, and where the shadow's own curve fell outside
    // the pane's the halo painted over the glass - a dark wedge in each corner
    // that a small radius hid and a large one does not.
    let sdf = |x: f32, y: f32| {
        let (depth, _, _) = lens_profile(
            x - margin as f32,
            y - margin as f32,
            panel_w as f32,
            panel_h as f32,
            radius,
        );
        -depth
    };
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            // The material covers the panel: leave it untouched.
            let d = sdf(px, py);
            if d <= 0.0 {
                continue;
            }
            // Both lobes reach zero with zero slope, so the halo has no outer
            // edge to catch the eye; the tight one carries the contact, the
            // wide one the spread. Together they peak lower than the old
            // single lobe, so the edge is felt rather than seen.
            let alpha = (255.0
                * (SHADOW_CONTACT_ALPHA * (-(d / SHADOW_CONTACT_SIGMA).powi(2)).exp()
                    + SHADOW_SPREAD_ALPHA * (-(d / SHADOW_SPREAD_SIGMA).powi(2)).exp()))
            .round()
            .clamp(0.0, 255.0) as u8;
            if alpha > 0 {
                out[(y * w + x) * 4 + 3] = alpha;
            }
        }
    }
    out
}

/// Clip the page's window to the panel box, generous by a couple of pixels.
///
/// The silhouette is NOT drawn here. It used to be: this window carried a GDI
/// polygon region of the panel's outline, ~1.5 px outside it, and a region has
/// no anti-aliasing at all - GDI fills its boundary in whole pixels. So on
/// every straight side the panel's edge was that polygon's, a pixel outside the
/// material, and each corner was a staircase of 48 chords. That is why a larger
/// radius looked worse and why the same panel looked right the moment the
/// system rounded the window instead.
///
/// The shape belongs to the material: the swapchain's mask carries a one
/// pixel-wide analytic ramp, and the page clips itself with the matching
/// polygon. All this window needs is to stop compositing the parts of its
/// permanently max-panel-sized surface that hold nothing, and a rectangle just
/// outside the panel does that without touching either edge.
const PANEL_REGION_SLACK: i32 = 2;

fn apply_panel_region(hwnd: isize, w: u32, h: u32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    let (ox, oy) = client_origin_in_window(hwnd);
    let region = unsafe {
        CreateRectRgn(
            ox - PANEL_REGION_SLACK,
            oy - PANEL_REGION_SLACK,
            ox + w as i32 + PANEL_REGION_SLACK,
            oy + h as i32 + PANEL_REGION_SLACK,
        )
    };
    if region.is_null() {
        return false;
    }
    unsafe {
        if SetWindowRgn(hwnd as _, region, 1) == 0 {
            // The system only owns the region on success.
            DeleteObject(region);
            return false;
        }
    }
    true
}

/// Offset of the client area's origin inside the window's own coordinates.
///
/// `SetWindowRgn` works in window coordinates, and a borderless tao window
/// still carries an invisible resize frame, so the client does not start at
/// (0, 0). Handing the region a client-sized polygon anchored at the window
/// origin shaves the frame width (~8 px) off the page's right and bottom.
fn client_origin_in_window(hwnd: isize) -> (i32, i32) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    let mut window = RECT::default();
    let mut origin = POINT { x: 0, y: 0 };
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd as _, &mut window);
        windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd as _, &mut origin);
    }
    (origin.x - window.left, origin.y - window.top)
}

/// Clip the glass window to the panel plus its shadow margin.
///
/// The glass HWND is permanently max-panel sized so a resize never touches
/// the swapchain, which means DWM composites the whole max surface even when
/// the panel is a 60 px bar. The region makes the window cover only what it
/// can paint: the panel and the margin its shadow reaches into. Rectangular
/// on purpose - the rounded silhouette is the backbuffer alpha mask's job,
/// and a GDI region cannot carry soft edges anyway.
fn apply_glass_region(hwnd: isize, w: u32, h: u32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    let (w, h) = glass_region_size(w, h);
    unsafe {
        let region = CreateRectRgn(0, 0, w as i32, h as i32);
        if region.is_null() {
            return false;
        }
        if SetWindowRgn(hwnd as _, region, 1) == 0 {
            DeleteObject(region);
            false
        } else {
            true
        }
    }
}

/// Rect the glass region covers, in physical px: the panel box plus the
/// margin its shadow falls into on every side.
fn glass_region_size(w: u32, h: u32) -> (u32, u32) {
    (w + SHADOW_MARGIN * 2, h + SHADOW_MARGIN * 2)
}

/// Worker-owned capture: duplication session + full-frame GPU mirror.
/// The mirror is what makes exact re-crops free after a panel resize:
/// the desktop image never has to come back to the CPU.
struct Capture {
    duplication: IDXGIOutputDuplication,
    mirror: ID3D11Texture2D,
    frame_w: u32,
    frame_h: u32,
    origin_x: i32,
    origin_y: i32,
    monitor: HMONITOR,
    protected_logged: bool,
}

/// Damped show response with a small overshoot and a finite deadline.
fn swell_bend(elapsed_ms: f32) -> f32 {
    if elapsed_ms >= SWELL_MS { return 1.0; }
    let mut spring = Spring { value: SWELL_START, velocity: 0.0 };
    spring.step(1.0, elapsed_ms.max(0.0) / 1000.0);
    spring.value
}

/// Exact solution of an underdamped spring. Retarget without throwing away
/// velocity; elapsed wall time, not frame count, determines motion.
#[derive(Clone, Copy)]
struct Spring { value: f32, velocity: f32 }

impl Spring {
    fn step(&mut self, target: f32, seconds: f32) {
        let seconds = seconds.clamp(0.0, 1.0);
        let decay = 22.0_f32;
        let frequency = 22.0_f32;
        let offset = self.value - target;
        let sine_weight = (self.velocity + decay * offset) / frequency;
        let (sin, cos) = (frequency * seconds).sin_cos();
        let envelope = (-decay * seconds).exp();
        let wave = offset * cos + sine_weight * sin;
        self.value = target + envelope * wave;
        self.velocity = envelope * (-decay * wave + frequency * (-offset * sin + sine_weight * cos));
        if (self.value - target).abs() < 0.0001 && self.velocity.abs() < 0.002 {
            self.value = target;
            self.velocity = 0.0;
        }
    }
}

/// What the worker should do with this pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pass {
    /// Take a frame: the panel is up, or the startup prewarm still owes one.
    Frame,
    /// Hidden idle: decide the material, then wait out the poll interval.
    Poll,
    /// Hidden idle, poll interval not elapsed yet: sleep and re-check.
    Wait,
}

/// Hidden passes decide the material only, once per `HIDDEN_POLL_MS`.
///
/// Nothing is presented while hidden and no full-rate acquire/render runs,
/// but the material must still track the backdrop: the host pushes the
/// show state — palette included — *before* it reveals the panel, so that
/// push has to already carry the current backdrop's material or the page
/// paints the last session's. The startup prewarm is exempt: it must
/// present so the first show has a ready surface.
fn pass_plan(visible: bool, prewarm_pending: bool, since_poll_ms: u64) -> Pass {
    if visible || prewarm_pending {
        return Pass::Frame;
    }
    if since_poll_ms < HIDDEN_POLL_MS {
        return Pass::Wait;
    }
    Pass::Poll
}

/// Present pacing for swell passes: a static desktop never sends a frame,
/// so the swell re-presents the held mirror - paced like a capture, so a
/// stalled desktop cannot spin the loop.
fn swell_pass_due(since_present_ms: u64, frame_cap_ms: u64) -> bool {
    since_present_ms >= frame_cap_ms
}

/// Does the desktop count as producing frames of its own?
///
/// `since_last_frame_ms` is how long ago the desktop last handed us a
/// frame; `None` means it never has. Deliberately a question about *age*,
/// not about the previous pass: see `swell_wants_mirror` for why a
/// per-pass answer breaks a show over playing video.
fn desktop_recent(since_last_frame_ms: Option<u64>) -> bool {
    since_last_frame_ms.is_some_and(|ms| ms < DESKTOP_RECENT_MS)
}

/// Does a due swell pass need the held mirror?
///
/// Only while the desktop is not giving frames of its own. Both sources
/// paint the same animation, but the mirror is frozen while the panel is
/// visible, and a mirror re-present resets the gate that paces captures:
/// with one running, every capture pass gets dropped and the backdrop
/// holds still for the whole swell (SWELL_MS) — a stale first frame over
/// anything playing, which is what every open used to look like.
///
/// `desktop_recent` must mean "the desktop produced a frame recently",
/// never "the last pass got one": the desktop yields a frame every
/// 16-33ms while this loop turns over in 2-5ms, so a per-pass flag reads
/// false for most passes *while video is plainly playing*, and the whole
/// show degrades back to a frozen mirror.
fn swell_wants_mirror(swell_due: bool, desktop_recent: bool) -> bool {
    swell_due && !desktop_recent
}

/// How long the show's refresh pass waits for a newer desktop frame.
///
/// Only an animating desktop can produce one inside the wait; a still one
/// has already been captured by the hidden poll, so waiting there would
/// spend the reveal's frame budget to prove nothing changed. One frame at
/// 120 Hz is the ceiling: enough to catch a 60/120 Hz refresh, short
/// enough that a stalled desktop costs a fraction of the show.
fn refresh_wait_ms(desktop_recent: bool) -> u32 {
    if desktop_recent {
        SHOW_REFRESH_WAIT_MS
    } else {
        0
    }
}

/// Per-show state the worker arms on a fresh show and consumes while it
/// presents: one held re-present and one lens swell.
struct ShowCycle {
    /// Re-present the held mirror on the next pass. A show is about to be
    /// revealed and a flip swapchain paints nothing until the next
    /// Present, while the desktop may stay still for a while yet.
    refresh: bool,
    /// When the current swell began, if one is running.
    swell: Option<Instant>,
}

impl ShowCycle {
    /// A show is coming: re-present the held mirror before the reveal. The
    /// settle is a separate arm (`arm_swell`) that waits for the reveal.
    fn arm(&mut self) {
        self.refresh = true;
    }

    /// The panel is on screen: start the settle. Arming it with the show
    /// spent most of `SWELL_MS` while the page was still painting, so the
    /// visible part was only the tail of the spring.
    fn arm_swell(&mut self) {
        self.swell = Some(Instant::now());
    }

    /// Take the pending held re-present. One per show — a refresh that is
    /// never consumed re-presents the mirror every pass.
    fn take_refresh(&mut self) -> bool {
        std::mem::take(&mut self.refresh)
    }

    /// Lens strength this pass, and whether the swell is still running.
    fn bend(&mut self) -> (f32, bool) {
        match self.swell {
            Some(t0) => self.bend_at(t0.elapsed().as_secs_f32() * 1000.0),
            None => (1.0, false),
        }
    }

    /// [`Self::bend`] for an elapsed time, so the run-out is testable
    /// without a clock. Clears only at the deadline, not the first spring
    /// crossing of 1 (which would cut off the rebound).
    fn bend_at(&mut self, elapsed_ms: f32) -> (f32, bool) {
        let value = swell_bend(elapsed_ms);
        if elapsed_ms >= SWELL_MS {
            self.swell = None;
            (value, false)
        } else {
            (value, true)
        }
    }

    /// Is a swell running (so this pass should re-present the mirror)?
    fn swelling(&self) -> bool {
        self.swell.is_some()
    }
}

/// Pull the desktop's newest frame into the GPU mirror, if the desktop
/// has produced one since the last acquire. Returns whether the mirror
/// moved. The copy stays on the GPU so a large desktop frame never crosses
/// the bus just to be cropped.
///
/// A show wants the desktop as it is *now*, not as the hidden poll last
/// saw it: the poll runs every `HIDDEN_POLL_MS`, which is most of a
/// second of video motion, and the reveal shows whatever we present next.
/// AcquireNextFrame only yields when the desktop changed, so this either
/// hands us the current image or proves nothing has changed since the
/// poll - and then the mirror is already current, so a timeout is not a
/// miss. `wait_ms` is therefore spent only on a desktop that is animating
/// but slower than the wait. Nonblocking at 0, and any failure (lost
/// access, dead session) leaves the mirror untouched; the capture path
/// proper handles a dead session on its next pass.
fn refresh_mirror(cap: &mut Capture, context: &ID3D11DeviceContext, wait_ms: u32) -> bool {
    let mut info: windows::Win32::Graphics::Dxgi::DXGI_OUTDUPL_FRAME_INFO =
        unsafe { std::mem::zeroed() };
    let mut resource: Option<IDXGIResource> = None;
    match unsafe {
        cap.duplication
            .AcquireNextFrame(wait_ms, &mut info as *mut _, &mut resource as *mut _)
    } {
        Ok(()) => {}
        Err(_) => return false,
    }
    let copied = (|| -> Result<(), String> {
        let texture: ID3D11Texture2D = resource
            .as_ref()
            .ok_or("empty frame resource")?
            .cast()
            .map_err(|e| format!("frame QI texture failed: {e:?}"))?;
        unsafe { context.CopySubresourceRegion(&cap.mirror, 0, 0, 0, 0, &texture, 0, None) };
        Ok(())
    })()
    .is_ok();
    let _ = unsafe { cap.duplication.ReleaseFrame() };
    copied
}

/// Count a failed engine build/rebuild. Three straight is a poisoned graph
/// rather than a transient: tell the host to go opaque, once. The worker
/// still retries, so a lucky recovery wins the pixels back without a restart
/// (the host only needs the flag for the page surface).
fn note_engine_failure(n: &mut u32, proxy: &EventLoopProxy<UiCommand>) {
    *n += 1;
    if *n >= 3 && !glass_failed() {
        mark_glass_failed();
        crate::logging::warn(
            "[nex][refract] engine failed repeatedly — requesting opaque fallback",
        );
        let _ = proxy.send_event(UiCommand::GlassFailed);
    }
}

/// Service this thread's window messages.
///
/// The glass windows are created and owned by the worker thread, and the shell
/// sends them `WM_SETCURSOR` / `WM_NCHITTEST` with a reply timeout. A thread
/// that never pumps never answers, so Windows paints its busy cursor over the
/// whole strip and offers "not responding" when the strip is clicked. Pumping
/// between frames costs nothing and lets the glass keep its own arrow.
fn pump_thread_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn worker_main(
    glass_sys: isize,
    initial_main_sys: isize,
    rx: Receiver<GlassConfig>,
    proxy: EventLoopProxy<UiCommand>,
    ready: Arc<AtomicBool>,
    init_max: (u32, u32),
) {
    let hwnd = HWND(glass_sys as *mut std::ffi::c_void);
    crate::logging::info("[nex][refract] worker alive (D3D11/DXGI/D2D need no COM init here)");
    let mut engine: Option<Engine> = None;
    // Held at worker scope, not inside the panel's engine: the bar's pane draws
    // from the same device and the same capture, so the device has to outlive one
    // surface's engine and be shared by both.
    let mut gpu: Option<Gpu> = None;
    // The bar's surface: its own top-level glass window and its own engine over the
    // shared device. Both exist only while the bar does.
    let mut bar_window: Option<GlassWindow> = None;
    let mut bar_engine: Option<Engine> = None;
    // Watches the strip's frames once the page is out of the capture, and puts
    // it back if that blacked the strip (see `BlackoutGuard`).
    let mut bar_blackout = BlackoutGuard::default();
    let worker_started = Instant::now();
    // Whether the bar's glass has been un-cloaked. `GlassWindow::create` starts
    // cloaked so a hidden window never composes an empty surface; the panel is
    // un-cloaked by the host's reveal handshake, but the bar has no host window
    // call for this, so its first presented frame is the reveal. Without it the
    // strip stayed empty and the desktop showed through a hole that read as
    // "glass with a slight tint".
    let mut bar_revealed = false;
    // The strip's own palette decision, scored over the strip and not the panel's
    // rect: a bright title bar at the top edge is exactly the CIQ-322 failure.
    let mut bar_material = Material {
        luma: None,
        floor: None,
        material: PanelMaterial::Lens,
        worst_dark: 0.0,
        worst_light: 0.0,
        light: false,
        pending: None,
        flipped_at: None,
        fresh: false,
    };
    let mut bar_palette_sent: Option<bool> = None;
    let mut capture: Option<Capture> = None;
    let mut visible = false;
    let mut main_sys: isize = initial_main_sys;
    // Max panel the buffers/HWND cover (grow-only in steady state).
    let mut max_wh = init_max;
    // Requested panel size from the host; preferred over the polled
    // rect so the first render after a resize is already correct.
    let mut cfg_panel: Option<(u32, u32)> = None;
    let mut scale = 1.0;
    // Build and render one frame while hidden, so the first show has a
    // ready surface instead of waiting for D3D/capture initialization.
    let mut prewarm_pending = true;
    // Present cap follows the panel's display: a 144 Hz monitor should not
    // get 60 Hz glass. Recomputed when the panel changes monitor.
    let refresh_hz = monitor_refresh_hz(hwnd);
    let mut frame_cap_ms = display_frame_cap_ms(refresh_hz);
    crate::logging::info(&format!(
        "[nex][refract] display refresh {refresh_hz} Hz, present cap {frame_cap_ms} ms"
    ));
    let mut last_present = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    // Anchor for the hidden material poll.
    let mut last_warm = Instant::now();
    let mut stat_t = Instant::now();
    let (mut n_cap, mut n_pre, mut copy_us, mut render_us) = (0u64, 0u64, 0u64, 0u64);
    // "Is the strip actually being redrawn while the panel is hidden?" - the
    // question `presented/s` cannot answer, because it counts the panel only.
    let mut n_bar = 0u64;
    // Last panel position the glass was aligned to. Re-align if the
    // window position changes while the capture worker is active.
    let mut last_glass_at = (0i32, 0i32);
    // Full-frame staging mirror valid yet (fresh capture starts
    // uninitialized; first mirrored frame arms it).
    let mut staged = false;
    // When the desktop last handed us a frame. Not a per-pass flag: the
    // desktop yields one frame every 16-33ms (60Hz compose, 30fps video)
    // while this loop turns over every 2-5ms, so "did the last pass
    // acquire" is false for most passes *while video is plainly
    // playing*. The swell asks this and the answer has to mean "the
    // desktop is producing frames", not "one happened to land just now".
    let mut last_desktop_frame: Option<Instant> = None;
    // Last bar window this worker saw published. The handle arrives after the
    // worker starts - the bar thread creates its window on its own schedule - so
    // it is polled here rather than taken at startup. The pane itself is not built
    // yet: this only proves the handle reaches the thread that owns every D3D
    // object, which is the thing step 3 needs and the thing that cannot be faked.
    let mut last_bar_sys: isize = 0;
    // Backdrop-driven material (surface appearance + page palette).
    // Seeded dark; the host sends the text theme on create and on each
    // show, and every captured frame re-decides from the backdrop.
    let mut material = Material {
        luma: None,
        floor: None,
        material: PanelMaterial::Lens,
        worst_dark: 0.0,
        worst_light: 0.0,
        light: false,
        pending: None,
        flipped_at: None,
        fresh: false,
    };
    // Last material the host asked for. Defaults to the lens so a host that
    // never sends one (older build, tests) draws exactly what it drew before.
    let mut panel_material = PanelMaterial::default();
    // Last material the page was told about; None forces a re-send.
    let mut palette_sent: Option<bool> = None;
    // Last adaptive-ink value sent, and when. Quantized, rate-limited:
    // the page only needs the ramp, not every captured frame's estimate.
    let mut ink_sent: Option<u8> = None;
    let mut ink_at: Option<Instant> = None;
    // Per-show state: the held re-present and the lens swell a fresh show
    // arms (see `ShowCycle`).
    let mut cycle = ShowCycle { refresh: false, swell: None };
    // Last presented capture box, fallback fill when the mirror is not
    // yet armed (static desktop + panel change before first frame).
    // Straight failures in a row: a poisoned device/capture never heals
    // by retrying the same calls, so rebuild everything after a few.
    let mut n_fail = 0u32;
    // Engine build/rebuild failures in a row. Kept separate from capture
    // failures: one is a poisoned GPU graph, the other a stale session.
    let mut n_engine_fail = 0u32;
    // Capture-start failures in a row. Escalate to the opaque fallback
    // after a few so a laptop that can never duplicate its output (hybrid
    // GPU, protected session) stops rendering a transparent panel.
    let mut n_capture_fail = 0u32;
    /// The device has to be rebuilt on the next pass: it was removed under us, or
    /// the panel moved to a monitor another adapter drives (CIQ-270).
    let mut expire_engine = false;
    let mut last_engine_rebuild: Option<Instant> = None;
    let mut capture_failed_escalated = false;
    // When the current outage began, for the time-based fallback above.
    let mut capture_failed_at: Option<Instant> = None;
    // Evidence that capture is back for good, not for one frame. Reset by any
    // capture loss or start failure (see RECOVERY_FRAMES).
    let mut recovery_frames = 0u32;
    let mut recovery_since: Option<Instant> = None;
    let mut motion = crate::overlay::platform::animations_enabled();
    let mut interaction = Spring { value: 1.0, velocity: 0.0 };
    let mut interaction_at = Instant::now();
    let mut interaction_dirty = false;
    let mut previous_panel = (0, 0);
    // The appearance resize gets no typing kick; the reveal allows one.
    let mut kick_ready = false;
    // Configs consumed by the idle wait below: drained at the top of the
    // next pass instead of being lost with the wake-up.
    let mut pending_cfgs: Vec<GlassConfig> = Vec::new();

    loop {
        // Keep the glass windows answering hover/click on the thread that owns
        // them, even before the first frame or while the pane is rebuilding.
        pump_thread_messages();
        loop {
            let cfg = match pending_cfgs.pop() {
                Some(cfg) => cfg,
                None => match rx.try_recv() {
                    Ok(cfg) => cfg,
                    Err(_) => break,
                },
            };
            if let Some(v) = cfg.visible {
                if v && !visible {
                    motion = crate::overlay::platform::animations_enabled();
                    interaction = Spring { value: 1.0, velocity: 0.0 };
                    interaction_at = Instant::now();
                    // Fresh show: re-announce the material, the page may
                    // have re-seeded its palette to the system theme.
                    palette_sent = None;
                    ink_sent = None;
                    ink_at = None;
                    // And let the first frame decide outright, so the
                    // page palette lands with the glass instead of
                    // waiting for the desktop to change eight times.
                    material.fresh = true;
                    material.pending = None;
                    if let Some(e) = &engine { *e.tint_grid.borrow_mut() = None; }
                    // Present the held mirror before the reveal. The settle
                    // waits for the reveal itself (`arm_swell`), so it runs
                    // while the panel is visible instead of behind the
                    // page's first paint.
                    cycle.arm();
                    cycle.swell = None;
                    // No typing kick before the panel is on screen: the
                    // page's first measurement would wobble at appearance.
                    kick_ready = false;
                    if !motion { cycle.swell = None; }
                }
                if !v {
                    cycle.swell = None;
                    cycle.refresh = false;
                    interaction_dirty = false;
                }
                visible = v;
            }
            if cfg.revealed && visible && motion {
                // The panel is on screen: run the settle from here. The
                // panel is up and static for `SWELL_MS`, so the mirror
                // needs to keep re-presenting (see `swelling`).
                cycle.arm_swell();
                // Typing kicks are wanted again now that the appearance
                // resize is behind us.
                kick_ready = true;
            }
            if cfg.main_sys != 0 {
                main_sys = cfg.main_sys;
            }
            if let Some(m) = cfg.max_wh {
                max_wh = m;
            }
            if let Some(p) = cfg.panel_wh {
                cfg_panel = Some(p);
            }
            if let Some(m) = cfg.material {
                // Applies to the next presented frame. The lens numbers are
                // untouched; `present_shader` picks a different look.
                panel_material = m;
                // The palette score and the ink ramp are measured against the
                // alpha this material paints, so the model follows the look.
                material.material = m;
                if let Some(e) = &engine {
                    e.set_material(m);
                }
            }
            if let Some(s) = cfg.scale { scale = s; }
            if cfg.scale.is_some() || cfg.main_sys != 0 {
                // A new window/monitor: the panel may have moved to a
                // display with a different refresh. Cheap (one GDI query)
                // and only on show/move, never per frame.
                frame_cap_ms = display_frame_cap_ms(monitor_refresh_hz(hwnd));
            }
            if let Some(dark) = cfg.theme_dark {
                // The theme seeds the material once, before any backdrop
                // has been seen. After that the backdrop rules: seeding
                // on every show would flip a backdrop that has not moved
                // whenever it sits inside the hysteresis band.
                if material.luma.is_none() {
                    material.light = !dark;
                    material.pending = None;
                    if let Some(e) = engine.as_ref() {
                        e.set_tint(material.wash());
                    }
                }
            }
        }
        if main_sys == 0 {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        // Hidden: hold the duplication session + staging mirror (no
        // full-rate acquire/render) so the next show presents a fresh
        // frame within milliseconds instead of paying a capture restart.
        // A slow poll still decides the material (see `pass_plan`).
        // ponytail: one idle session at 4Hz; no present while hidden.
        let plan = pass_plan(visible, prewarm_pending, last_warm.elapsed().as_millis() as u64);
        if plan == Pass::Wait {
            // Sleep until the next material poll, but wake at once for a
            // config: a show must not wait out a timer, and a 10 ms spin is
            // 100 wakeups/s for nothing.
            let wait_ms = HIDDEN_POLL_MS
                .saturating_sub(last_warm.elapsed().as_millis() as u64)
                .max(1);
            if let Ok(cfg) = rx.recv_timeout(Duration::from_millis(wait_ms)) {
                pending_cfgs.push(cfg);
            }
            continue;
        }
        if plan == Pass::Poll {
            last_warm = Instant::now();
        }
        // Hidden idle passes decide the material only. The startup
        // prewarm still presents, so the first show has a ready surface.
        let warm = plan == Pass::Poll;
        let Some((mx, my, mw, mh)) = main_rect(main_sys) else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        // Requested size wins over the polled rect: tao applies resizes
        // async, so the rect lags the region by a frame and growth would
        // reveal stale buffer rows meanwhile.
        let (pw, ph) = cfg_panel.unwrap_or((mw, mh));
        // Position follow (see declaration): re-align + log on moves.
        if (mx, my) != last_glass_at {
            align_glass_to_main(hwnd, main_sys, max_wh.0, max_wh.1);
            crate::logging::info(&format!("[nex][refract] glass follows panel to ({mx},{my})"));
            last_glass_at = (mx, my);
            // May have landed on a monitor with a different refresh.
            frame_cap_ms = display_frame_cap_ms(monitor_refresh_hz(hwnd));
        }
        // Buffers + HWND cover the max panel; the region clips the
        // current size. Panel changes rebuild content bitmaps in place
        // (buffers stay valid, presents never stall); buffers grow only
        // on DPI/scale change. No steady-state ResizeBuffers, no lag.
        // Is the desktop producing frames of its own? Recent, not just
        // "the previous pass got lucky" - see the declaration.
        let moving = desktop_recent(last_desktop_frame.map(|t| t.elapsed().as_millis() as u64));
        // Lens strength this pass: rises through the show swell, 1 after.
        let now = Instant::now();
        let elapsed = now.duration_since(interaction_at).as_secs_f32();
        interaction_at = now;
        let mut pointer = POINT { x: 0, y: 0 };
        let inside = visible && unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pointer) }.is_ok()
            && pointer.x >= mx && pointer.x < mx + pw as i32
            && pointer.y >= my && pointer.y < my + ph as i32;
        let pressed = inside && unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(1)
        } < 0;
        let target = if pressed { 0.88 } else { 1.0 };
        let foreground = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let focused = foreground.0 as isize == main_sys;
        // Resting light is neutral: no edge wins until the pointer moves
        // over the panel, so all four sides stay equally lit at rest.
        let light = if inside && motion {
            (((pointer.x - mx) as f32 / pw.max(1) as f32 - 0.5) * 1.4,
             ((pointer.y - my) as f32 / ph.max(1) as f32 - 0.5) * 1.4, focused)
        } else { (0.0, 0.0, focused) };
        if let Some(e) = &engine {
            if e.light_direction.get() != light {
                e.light_direction.set(light);
                interaction_dirty |= visible;
            }
        }
        if motion && visible {
            if kick_ready && previous_panel != (0, 0) && previous_panel != (pw, ph) {
                interaction.velocity += if ph > previous_panel.1 { -1.5 } else { 1.5 };
            }
            let before = interaction.value;
            interaction.step(target, elapsed);
            interaction_dirty |= (before - interaction.value).abs() > 0.00001;
        } else {
            interaction = Spring { value: 1.0, velocity: 0.0 };
        }
        previous_panel = (pw, ph);
        let bend = cycle.bend().0 * interaction.value;
        // Backbuffer covers the max panel plus the shadow margin on every side.
        let (buf_w, buf_h) = (
            max_wh.0 + SHADOW_MARGIN * 2,
            max_wh.1 + SHADOW_MARGIN * 2,
        );
        // Set from inside the capture-ensure block, where `engine` is borrowed,
        // so the drop happens here at the top of the next pass instead.
        if expire_engine {
            expire_engine = false;
            engine = None;
            // The device is dropped with the last surface built over it, so the
            // next pass acquires a live one for both. The strip has no pane until
            // the next present, so the page is told to paint its fallback.
            bar_engine = None;
            set_bar_glass_live(false);
            bar_revealed = false;
            gpu = None;
        }
        if engine.is_none() {
            // A fresh device per build: a removed device is what this rebuild
            // exists to recover from. Every surface's engine is built over it, so a
            // rebuild that keeps a dead device would leave the bar unable to draw
            // for a reason nothing else would report.
            if gpu.is_none() {
                match Gpu::acquire(hwnd) {
                    Ok(acquired) => gpu = Some(acquired),
                    Err(error) => {
                        crate::logging::warn(&format!("[nex][refract] gpu acquire failed: {error}"));
                        note_engine_failure(&mut n_engine_fail, &proxy);
                        std::thread::sleep(Duration::from_millis(1000));
                        continue;
                    }
                }
            }
            let built = match gpu.as_ref() {
                Some(gpu) => Engine::build(gpu, hwnd, buf_w, buf_h, pw, ph, CORNER_RADIUS),
                None => Err("no device for the panel engine".to_string()),
            };
            match built {
                Ok(mut e) => {
                    if e.scale != scale {
                        e.scale = scale;
                        if let Err(error) = e.rebuild_content() {
                            crate::logging::warn(&format!("[nex][refract] scale rebuild failed: {error}"));
                            note_engine_failure(&mut n_engine_fail, &proxy);
                            continue;
                        }
                    }
                    e.light_direction.set(light);
                    e.set_material(panel_material);
                    engine = Some(e);
                    n_engine_fail = 0;
                },
                Err(error) => {
                    crate::logging::warn(&format!("[nex][refract] engine build failed: {error}"));
                    note_engine_failure(&mut n_engine_fail, &proxy);
                    std::thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            }
        } else if let Some(e) = engine.as_mut() {
            // Rebuild, then re-present below. Buffers stay valid through
            // a panel rebuild (no ResizeBuffers), so the old frame shows
            // meanwhile — never black.
            let mut rebuilt = false;
            let t0 = Instant::now();
            if buf_w > e.width || buf_h > e.height {
                // Rare (DPI/scale change): grow buffers (rebuilds inside).
                e.panel_w = pw;
                e.panel_h = ph;
                e.scale = scale;
                if let Err(error) = e.resize_buffers(buf_w, buf_h) {
                    crate::logging::warn(&format!("[nex][refract] engine resize failed: {error}"));
                    note_engine_failure(&mut n_engine_fail, &proxy);
                    engine = None;
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                rebuilt = true;
            } else if e.panel_w != pw || e.panel_h != ph || e.scale != scale {
                e.panel_w = pw;
                e.panel_h = ph;
                e.scale = scale;
                if let Err(error) = e.rebuild_content() {
                    crate::logging::warn(&format!("[nex][refract] content rebuild failed: {error}"));
                    note_engine_failure(&mut n_engine_fail, &proxy);
                    engine = None;
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                rebuilt = true;
            }
            // A show re-presents the same held frame: the window is about
            // to be revealed and a flip swapchain paints nothing until
            // the next Present, while the desktop may stay still for a
            // while yet.
            let refresh = cycle.take_refresh();
            // The swell re-presents the held frame: the desktop is often
            // static, so no captured frame would drive the animation.
            // Capped like a captured frame, and only while the desktop
            // has nothing of its own to paint it with.
            let swell_due = (cycle.swelling() || interaction_dirty)
                && swell_pass_due(last_present.elapsed().as_millis() as u64, frame_cap_ms);
            let swelling = swell_wants_mirror(swell_due, moving);
            // Swell passes are routine (a dozen per show): keep them out
            // of the log, only rebuilds and reveal refreshes are news.
            let announce = rebuilt || refresh;
            // A show is the one pass that must carry the desktop as it is
            // now: the host reveals as soon as the page paints, so this
            // present is the first thing seen. The hidden poll left the
            // mirror up to HIDDEN_POLL_MS stale, which reads as a frozen
            // frame over anything moving, so ask the desktop for a newer
            // one first and fall back to the mirror when it has none.
            let live = refresh
                && staged
                && capture.as_mut().is_some_and(|cap| {
                    refresh_mirror(cap, &e.context, refresh_wait_ms(moving))
                });
            if live {
                // A frame this fresh counts as the desktop moving: it *is*
                // the desktop, taken seconds later than any pass could.
                last_desktop_frame = Some(Instant::now());
            }
            if !warm && (rebuilt || refresh || swelling) {
                // Re-present the held desktop image. The crop runs on the
                // GPU, so a resize never needs the pixels on the CPU: the
                // mirror still holds the full desktop, and the new panel
                // box is cut out of it exactly.
                if staged {
                    if let Some(cap) = capture.as_ref() {
                        let pad = BLUR_PAD as i32;
                        let want_x = mx - cap.origin_x - pad;
                        let want_y = my - cap.origin_y - pad;
                        let (bx, by, bw, bh) = clamp_panel_box(
                            want_x,
                            want_y,
                            pw + BLUR_PAD * 2,
                            ph + BLUR_PAD * 2,
                            0,
                            0,
                            cap.frame_w,
                            cap.frame_h,
                        );
                        let dx = clamp_offset(bx, want_x);
                        let dy = clamp_offset(by, want_y);
                        let cropped = e
                            .copy_crop(&cap.mirror, bx, by, bw, bh, dx, dy)
                            .inspect_err(|error| {
                                crate::logging::warn(&format!(
                                    "[nex][refract] re-crop failed: {error}"
                                ));
                            })
                            .is_ok();
                        if cropped {
                            if let Some(sample) = e.sample_backdrop() {
                                if material.fresh {
                                    material.update(&sample);
                                    palette_sent = Some(material.light);
                                    let ink = material.ink();
                                    ink_sent = Some(ink);
                                    ink_at = Some(Instant::now());
                                    let _ = proxy
                                        .send_event(UiCommand::GlassPalette(material.light));
                                    let _ = proxy.send_event(UiCommand::GlassInk(ink));
                                }
                                if let Err(error) = e.update_local_tint(
                                    &sample,
                                    SAMPLE_W,
                                    SAMPLE_H,
                                    &material,
                                ) {
                                    crate::logging::warn(&format!(
                                        "[nex][refract] tint grid failed: {error}"
                                    ));
                                }
                            }
                            match e.present(&material, bend) {
                                Ok(()) => {
                                    n_pre += 1;
                                    interaction_dirty = false;
                                    last_present = Instant::now();
                                    if announce {
                                        // live: the desktop had a newer frame
                                        // than the hidden poll's. mirror: it
                                        // had none, so the mirror already was
                                        // the current desktop.
                                        let source = if live { "live" } else { "mirror" };
                                        crate::logging::info(&format!(
                                            "[nex][refract] panel {pw}x{ph} re-presented in {}ms ({source})",
                                            t0.elapsed().as_millis()
                                        ));
                                    }
                                    if refresh || rebuilt {
                                        // A show can use this held-mirror path
                                        // when the desktop is static. It is a
                                        // valid present for the current panel
                                        // size and must complete the host's
                                        // reveal handshake just like a newly
                                        // captured frame does below.
                                        let _ = proxy.send_event(
                                            UiCommand::GlassPresented { w: pw, h: ph },
                                        );
                                    }
                                }
                                Err(error) => crate::logging::warn(&format!(
                                    "[nex][refract] resize re-present failed: {error}"
                                )),
                            }
                        }
                    }
                }
            }
        }
        let eng = match engine.as_mut() {
            Some(e) => e,
            None => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        // Capture ensure (per monitor; restarts on move/ACCESS_LOST).
        let monitor_now = unsafe {
            MonitorFromWindow(HWND(main_sys as *mut std::ffi::c_void), MONITOR_DEFAULTTONEAREST)
        };
        let need_capture = match &capture {
            None => true,
            Some(c) => c.monitor != monitor_now,
        };
        if need_capture {
            capture = None;
            match Capture::start(&eng.device, monitor_now) {
                Ok(c) => {
                    n_capture_fail = 0;
                    capture_failed_escalated = false;
                    capture_failed_at = None;
                    crate::logging::info(&format!(
                        "[nex][refract] capture live {}x{}px",
                        c.frame_w, c.frame_h
                    ));
                    capture = Some(c);
                    staged = false;
                }
                Err(error) => {
                    n_capture_fail += 1;
                    // Reset the recovery window: this attempt did not produce a
                    // frame, so nothing presented from here counts toward stability.
                    recovery_frames = 0;
                    recovery_since = None;
                    // A refusal is not always "someone else holds the output".
                    // A driver reset leaves the device dead, and a panel that moved
                    // to a display on another GPU leaves this device unable to
                    // duplicate that output, and neither clears by retrying: the
                    // loop used to sit here until the process exited, opaque and
                    // warning on every attempt. Rebuilding is the only way out, and
                    // it has to be checked before the retry, not after N failures.
                    let removed = device_removed_reason(&eng.device);
                    let monitor_luid = monitor_adapter_luid(monitor_now);
                    if device_is_wrong(removed.as_deref(), eng.adapter_luid, monitor_luid)
                        && rebuild_allowed(last_engine_rebuild, Instant::now())
                    {
                        // Once per expiry, at whatever point in a long storm it
                        // happens, and it names the fault rather than the symptom.
                        crate::logging::warn(&format!(
                            "[nex][refract] glass device no longer fits this monitor ({}); rebuilding the engine",
                            match (&removed, eng.adapter_luid, monitor_luid) {
                                (Some(reason), _, _) => format!("device removed: {reason}"),
                                (None, Some(a), Some(b)) => format!("adapter {a:x} -> {b:x}"),
                                _ => "adapter unknown".to_string(),
                            }
                        ));
                        expire_engine = true;
                        last_engine_rebuild = Some(Instant::now());
                    }
                    // One line per incident, and every twentieth after it, rather
                    // than one per attempt.
                    if n_capture_fail <= 3 || n_capture_fail % 20 == 0 {
                        crate::logging::warn(&format!(
                            "[nex][refract] capture start failed ({n_capture_fail}): {error}"
                        ));
                    }
                    let failed_since = *capture_failed_at.get_or_insert_with(Instant::now);
                    if !capture_failed_escalated
                        && fallback_due(n_capture_fail, Some(failed_since), Instant::now(), warm)
                    {
                        capture_failed_escalated = true;
                        mark_glass_failed();
                        crate::logging::warn(&format!(
                            "[nex][refract] capture unavailable for {}ms - switching to the opaque fallback",
                            failed_since.elapsed().as_millis()
                        ));
                        let _ = proxy.send_event(UiCommand::GlassFailed);
                    }
                    let delay = capture_retry_delay_ms(
                        n_capture_fail,
                        warm,
                        failed_since.elapsed(),
                    );
                    std::thread::sleep(Duration::from_millis(delay));
                    continue;
                }
            }
        }
        // The bar's window, when it has one. Logged once on arrival: a strip that
        // never reaches the worker is a lens nobody can build, and the log is how
        // that is told apart from a lens that builds and does not paint.
        let bar_sys = BAR_SYS.load(Ordering::SeqCst);
        if bar_sys != last_bar_sys {
            last_bar_sys = bar_sys;
            if bar_sys != 0 {
                crate::logging::info(&format!(
                    "[nex][refract] bar window published hwnd={bar_sys:x} - strip pane is step 3"
                ));
            }
            // The pane itself comes next: a glass window at the strip and an engine
            // over the shared device. Dropped with the bar so a disabled or
            // fullscreen-release strip leaves nothing behind. The device lives at
            // worker scope for it.
            if bar_sys == 0 {
                bar_window = None;
                bar_engine = None;
                set_bar_glass_live(false);
                bar_revealed = false;
            } else if let Some(gpu) = gpu.as_ref() {
                // The strip's surface: same construction as the panel's, one
                // window wide as the monitor it hangs from and as tall as the
                // reserve. Positioning is the window's own job (it reads the bar's
                // rect), which is also what makes the engine's position-driven
                // crop sample the top of the desktop rather than the panel's rect.
                let strip_h = super::bar::bar_height_px(96).max(1) as u32;
                let strip_w = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                        windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN,
                    )
                }
                .max(1) as u32;
                if bar_window.is_none() {
                    match GlassWindow::create(bar_sys, strip_w, strip_h) {
                        Ok(w) => bar_window = Some(w),
                        Err(error) => {
                            crate::logging::warn(&format!(
                                "[nex][bar] strip surface failed: {error}"
                            ));
                        }
                    }
                }
                // The pane draws into the *glass window's* HWND, exactly as the
                // panel's does - not into `bar_sys`, which is the page's window.
                // Targeting the page left the glass surface empty and the strip a
                // sharp hole through to the desktop: the pane was presenting into
                // a window the user never sees the composition of.
                //
                // Buffers cover the shadow margin the glass window was grown by,
                // the same way the panel's do; the strip itself is the panel size.
                let bar_glass_hwnd = bar_window.as_ref().map(GlassWindow::hwnd);
                if bar_engine.is_none() {
                    if let Some(bar_hwnd) = bar_glass_hwnd {
                        let buf_w = strip_w + SHADOW_MARGIN * 2;
                        let buf_h = strip_h + SHADOW_MARGIN * 2;
                        match Engine::build(
                            gpu,
                            bar_hwnd,
                            buf_w,
                            buf_h,
                            strip_w,
                            strip_h,
                            0.0,
                        ) {
                            Ok(engine) => {
                                // The strip's look before its first frame, so the bar
                                // never opens on the lens when the saved background
                                // is acrylic or opaque.
                                apply_bar_look(&engine);
                                bar_engine = Some(engine);
                                // The buffer is `strip + 2*SHADOW_MARGIN` tall for
                                // the shadow; clip the window to just the strip so
                                // that band is never painted over, or hit-tested in
                                // front of, the app beneath the bar.
                                clip_bar_glass_region(
                                    bar_hwnd.0 as isize,
                                    buf_w,
                                    SHADOW_MARGIN + strip_h,
                                );
                                crate::logging::info(&format!(
                                    "[nex][bar] strip pane ready {strip_w}x{strip_h}px"
                                ));
                            }
                            Err(error) => crate::logging::warn(&format!(
                                "[nex][bar] strip pane failed: {error}"
                            )),
                        }
                    }
                }
            }
        }
        let cap = match capture.as_mut() {
            Some(c) => c,
            None => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        // Poll one frame (nonblocking), then block for the next one. A
        // sleep-poll rounds up to the OS timer (15.6 ms by default), which
        // would cap every display at 64 fps no matter what it can do; a
        // blocking acquire wakes on the frame itself, at driver precision.
        let mut info: windows::Win32::Graphics::Dxgi::DXGI_OUTDUPL_FRAME_INFO =
            unsafe { std::mem::zeroed() };
        let mut resource: Option<IDXGIResource> = None;
        let acquired = match unsafe {
            cap.duplication
                .AcquireNextFrame(0, &mut info as *mut _, &mut resource as *mut _)
        } {
            Ok(()) => true,
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                // Block for the next frame, but service the thread's window
                // messages while we wait: the glass windows are ours, and an
                // unanswered WM_SETCURSOR is the busy cursor Windows draws over
                // the strip - and the "not responding" a click then offers.
                let wait_ms = frame_cap_ms.max(1) as u64;
                let started = Instant::now();
                let mut got = false;
                loop {
                    pump_thread_messages();
                    match unsafe {
                        cap.duplication.AcquireNextFrame(
                            0,
                            &mut info as *mut _,
                            &mut resource as *mut _,
                        )
                    } {
                            Ok(()) => {
                                got = true;
                                break;
                            }
                            Err(ee) if ee.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                                if started.elapsed() >= Duration::from_millis(wait_ms) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(2));
                            }
                            Err(_) => break,
                        }
                    }
                    got
                }
            Err(e) => {
                crate::logging::warn(&format!("[nex][refract] acquire failed: {e:?} — restarting capture"));
                capture = None;
                recovery_frames = 0;
                recovery_since = None;
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
        };
        if !acquired {
            continue;
        }
        last_desktop_frame = Some(Instant::now());
        n_cap += 1;
        if info.ProtectedContentMaskedOut.0 != 0 {
            if !cap.protected_logged {
                cap.protected_logged = true;
                crate::logging::warn(
                    "[nex][refract] protected pixels are masked by Windows; presenting the rest of each frame",
                );
            }
        }
        // FPS cap: skip upload/draw but always release. No sleep: the next
        // pass blocks on the next desktop frame, so this costs one acquire.
        if Instant::now().duration_since(last_present) < Duration::from_millis(frame_cap_ms) {
            let _ = unsafe { cap.duplication.ReleaseFrame() };
            continue;
        }
        let pad = BLUR_PAD as i32;
        let want_x = mx - cap.origin_x - pad;
        let want_y = my - cap.origin_y - pad;
        let (bx, by, bw, bh) = clamp_panel_box(
            want_x,
            want_y,
            pw + BLUR_PAD * 2,
            ph + BLUR_PAD * 2,
            0,
            0,
            cap.frame_w,
            cap.frame_h,
        );
        if bw == 0 || bh == 0 {
            let _ = unsafe { cap.duplication.ReleaseFrame() };
            continue;
        }
        let dx = clamp_offset(bx, want_x);
        let dy = clamp_offset(by, want_y);
        let frame_ok = (|| -> Result<(u64, u64), String> {
            let tex: ID3D11Texture2D = resource
                .as_ref()
                .ok_or("empty frame resource")?
                .cast()
                .map_err(|e| format!("frame QI texture failed: {e:?}"))?;
            // Keep the full desktop on the GPU: a later resize cuts a new
            // panel box out of it for free, even if the desktop never
            // changes again. Only the panel crop is fed to the effects;
            // the mirror itself is never read on the CPU.
            unsafe {
                eng.context.CopySubresourceRegion(
                    &cap.mirror, 0, 0, 0, 0, &tex, 0, None,
                );
            }
            let t0 = Instant::now();
            eng.copy_crop(&tex, bx, by, bw, bh, dx, dy)?;
            let us = t0.elapsed().as_micros() as u64;
            let render_t = Instant::now();
            // Material and tint statistics need pixels, but only a 16x16
            // downsample of them. This keeps the per-frame CPU work at
            // 1 KiB instead of a full-panel Map + memcpy + upload.
            let sample = eng.sample_backdrop();
            let flipped = match &sample {
                Some(pixels) => material.update(pixels),
                None => false,
            };
            // The panel draws only while visible: a hidden poll decides the
            // material only.
            if !warm {
                if let Some(pixels) = &sample {
                    eng.update_local_tint(pixels, SAMPLE_W, SAMPLE_H, &material)?;
                }
                eng.present(&material, bend)?;
                // Reveal handshake: the host lifts the glass cloak only on a
                // frame that matches the panel size it is about to show, so
                // the first thing seen is this backdrop rather than the last
                // session's held buffer. Cheap to repeat; the host ignores
                // every ack once it is revealed.
                let _ = proxy.send_event(UiCommand::GlassPresented { w: pw, h: ph });
            }
            // The bar is its own window with its own visibility, so it presents
            // whether or not the panel is showing. Leaving this inside `!warm`
            // froze a persistent top strip the moment the panel closed - it held
            // the page's fallback token instead of the desktop behind it, which is
            // exactly the flat `#202020` a sample kept reading.
            //
            // The strip draws from the same frame, not a second capture: one
            // duplicator per output is all DXGI allows, so the bar's engine
            // copies its own crop - the top strip - out of the frame taken above.
            // Present after the panel so the strip cannot hold a frame the panel
            // has moved on from.
            // Not showing: park the pane. Visibility is the DWM cloak alone,
            // so the window keeps its last presented frame and a re-show is a
            // cloak lift rather than a rebuild - a strip that came back empty
            // for a frame read as paint in the wrong layer. The page is not the
            // fallback here: WebView2 hides its child HWND on its own schedule,
            // so only the pane can be relied on to have pixels.
            if !BAR_SHOWN.load(Ordering::SeqCst) {
                if bar_revealed {
                    if let Some(bw) = bar_window.as_ref() {
                        bw.show(false);
                    }
                    bar_revealed = false;
                    set_bar_glass_live(false);
                }
            } else {
                if let Some(bar_eng) = bar_engine.as_mut() {
                    // The strip's look, applied before this frame so a theme change
                    // cannot land as material-then-colour: the surface the user picked
                    // is the surface that paints, in the first frame after the save.
                    apply_bar_look(bar_eng);
                    // Sample the strip the way the panel samples its box: the desktop
                    // under the bar's own screen rect, padded by `BLUR_PAD` so the
                    // blur has real pixels to reach into, clamped at the screen's top
                    // edge. Copying `(0,0)` alone left the pad uninitialised and the
                    // pane presented transparent - the strip read as the raw desktop.
                    let mut bar_rect = windows_sys::Win32::Foundation::RECT::default();
                    let _ = unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(
                            bar_sys as _,
                            &mut bar_rect,
                        )
                    };
                    let pad = BLUR_PAD as i32;
                    let want_x = bar_rect.left - cap.origin_x - pad;
                    let want_y = bar_rect.top - cap.origin_y - pad;
                    let (bx, by, bw, bh) = clamp_panel_box(
                        want_x,
                        want_y,
                        bar_eng.panel_w + BLUR_PAD * 2,
                        bar_eng.panel_h + BLUR_PAD * 2,
                        0,
                        0,
                        cap.frame_w,
                        cap.frame_h,
                    );
                    let dx = clamp_offset(bx, want_x);
                    let dy = clamp_offset(by, want_y);
                    let cropped = if bw == 0 || bh == 0 {
                        Err("empty strip crop".to_string())
                    } else {
                        bar_eng.copy_crop(&tex, bx, by, bw, bh, dx, dy)
                    };
                    if let Err(error) = cropped {
                        crate::logging::warn(&format!("[nex][bar] strip crop failed: {error}"));
                    } else {
                        let bar_sample = bar_eng.sample_backdrop();
                        let bar_flipped = match &bar_sample {
                            Some(pixels) => bar_material.update(pixels),
                            None => false,
                        };
                        if let Some(pixels) = &bar_sample {
                            bar_eng.update_local_tint(
                                pixels, SAMPLE_W, SAMPLE_H, &bar_material,
                            )?;
                            let excluded = BAR_PAGE_EXCLUDED.load(Ordering::SeqCst);
                            let now_ms = worker_started.elapsed().as_millis() as u64;
                            if bar_blackout.observe(excluded, sample_is_black(pixels), now_ms) {
                                BAR_EXCLUSION_BLACKOUT.store(true, Ordering::SeqCst);
                                crate::logging::warn(
                                    "[nex][bar] strip reads pure black since the page left the capture - putting the page back (CIQ-351 fallback)",
                                );
                            }
                        }
                        bar_eng.present(&bar_material, bend)?;
                        // First presented frame: lift the cloak, so the strip shows
                        // the material rather than the desktop through an empty hole.
                        if !bar_revealed {
                            if let Some(bw) = bar_window.as_ref() {
                                bw.show(true);
                            }
                            bar_revealed = true;
                        }
                        n_bar += 1;
                        // A frame is behind the pixels now: the page can drop its
                        // surface and let the refracted strip show through.
                        set_bar_glass_live(true);
                        set_bar_palette(bar_material.light, bar_material.ink());
                        if bar_flipped || bar_palette_sent != Some(bar_material.light) {
                            bar_palette_sent = Some(bar_material.light);
                            crate::logging::info(&format!(
                                "[nex][bar] strip palette {}",
                                if bar_material.light { "light (dark text)" } else { "dark (light text)" }
                            ));
                        }
            }
            }
            }
            if flipped || palette_sent != Some(material.light) {
                palette_sent = Some(material.light);
                // Worth a line: this is the one decision the owner can
                // check against what is on screen ("black text over a
                // bright panel, not over its dark edge").
                crate::logging::info(&format!(
                    "[nex][refract] palette {} p10={:.2} p50={:.2} worst_dark={:.2} worst_light={:.2}{}",
                    if material.light { "light (dark text)" } else { "dark (light text)" },
                    material.floor.unwrap_or(0.0),
                    material.luma.unwrap_or(0.0),
                    material.worst_dark,
                    material.worst_light,
                    if flipped { " (flipped)" } else { "" },
                ));
                let _ = proxy.send_event(UiCommand::GlassPalette(material.light));
            }
            if sample.is_some() {
                let ink = material.ink();
                let due = ink_sent != Some(ink)
                    && ink_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(INK_RATE_MS));
                if due {
                    ink_sent = Some(ink);
                    ink_at = Some(Instant::now());
                    let _ = proxy.send_event(UiCommand::GlassInk(ink));
                }
            }
            let render_us = render_t.elapsed().as_micros() as u64;
            let _ = unsafe { cap.duplication.ReleaseFrame() };
            Ok((us, render_us))
        })();
        match frame_ok {
            Ok((us, frame_render_us)) => {
                copy_us += us;
                render_us += frame_render_us;
                n_fail = 0;
                // Frames are flowing again, but that alone does not prove the
                // capture is stable: a storm gives single frames between
                // ACCESS_LOSTs. Only un-park the opaque fallback once enough of
                // them have landed over a long enough span, or the page goes back
                // to its transparent styling with nothing behind it (CIQ-323).
                if glass_failed() {
                    if recovery_since.is_none() {
                        recovery_since = Some(Instant::now());
                    }
                    recovery_frames += 1;
                    if recovery_complete(recovery_frames, recovery_since, Instant::now())
                        && mark_glass_ok()
                    {
                        crate::logging::info(&format!(
                            "[nex][refract] renderer recovered — restoring glass after {recovery_frames} frames"
                        ));
                        recovery_frames = 0;
                        recovery_since = None;
                        let _ = proxy.send_event(UiCommand::Apply);
                    }
                }
                staged = true;
                if !warm {
                    n_pre += 1;
                    interaction_dirty = false;
                    last_present = Instant::now();
                }
                // Whether the panel is revealed at all is the host's call;
                // this only marks a frame as having been presented ever.
                ready.store(true, Ordering::Release);
                if prewarm_pending {
                    prewarm_pending = false;
                    if !visible {
                        crate::logging::info("[nex][refract] first frame prewarmed while hidden");
                    }
                }
            }
            Err(error) => {
                let _ = unsafe { cap.duplication.ReleaseFrame() };
                n_fail += 1;
                crate::logging::warn(&format!("[nex][refract] frame failed: {error}"));
                if n_fail >= 3 {
                    crate::logging::warn(
                        "[nex][refract] 3 straight frame failures — full engine+capture reset",
                    );
                    capture = None;
                    engine = None;
                    n_fail = 0;
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        if stat_t.elapsed() >= Duration::from_secs(5) {
            let avg = if n_pre > 0 { copy_us / n_pre } else { 0 };
            let render_avg = if n_pre > 0 { render_us / n_pre } else { 0 };
            crate::logging::info(&format!(
                "[nex][refract] captured/s={n_cap} presented/s={n_pre} bar_presents={n_bar} copy_avg={avg}us render_avg={render_avg}us"
            ));
            stat_t = Instant::now();
            n_cap = 0;
            n_pre = 0;
            n_bar = 0;
            copy_us = 0;
            render_us = 0;
        }
    }
}

impl Capture {
    fn start(device: &ID3D11Device, monitor: HMONITOR) -> Result<Capture, String> {
        if let Some(reason) = forced_capture_refusal() {
            return Err(reason);
        }
        // Independent factory (not the device's parent): enumerate every
        // adapter/output, duplicate the first matching output that takes
        // our device. Survives multi-GPU boxes where device and output
        // live on different adapters.
        let factory: IDXGIFactory = unsafe {
            CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))
                .map_err(|e| format!("capture factory failed: {e:?}"))?
        };
        let mut duplication: Option<IDXGIOutputDuplication> = None;
        let mut ai = 0u32;
        'adapters: loop {
            let adapter: IDXGIAdapter = match unsafe { factory.EnumAdapters(ai) } {
                Ok(a) => a,
                Err(_) => break,
            };
            ai += 1;
            let mut oi = 0u32;
            loop {
                let output: IDXGIOutput = match unsafe { adapter.EnumOutputs(oi) } {
                    Ok(o) => o,
                    Err(_) => break,
                };
                oi += 1;
                let matches = unsafe {
                    output
                        .GetDesc()
                        .map(|desc| desc.Monitor == monitor)
                        .unwrap_or(false)
                };
                if !matches {
                    continue;
                }
                let output1: IDXGIOutput1 = match output.cast() {
                    Ok(o) => o,
                    Err(error) => {
                        crate::logging::warn(&format!(
                            "[nex][refract] output QI IDXGIOutput1 failed: {error:?}"
                        ));
                        continue;
                    }
                };
                match unsafe { output1.DuplicateOutput(device) } {
                    Ok(dup) => {
                        duplication = Some(dup);
                        break 'adapters;
                    }
                    Err(error) => {
                        // Once per refusal streak. A four-minute ACCESS_DENIED run
                        // calls this hundreds of times, and the caller already logs
                        // the failure with its own backoff (CIQ-323).
                        static REFUSALS: AtomicU32 = AtomicU32::new(0);
                        let n = REFUSALS.fetch_add(1, Ordering::Relaxed) + 1;
                        if n <= 2 || n % 20 == 0 {
                            crate::logging::warn(&format!(
                                "[nex][refract] DuplicateOutput refused ({n} in a row, adapter mismatch or another duplicator): {error:?}"
                            ));
                        }
                    }
                }
            }
        }
        let duplication = duplication.ok_or("no output on the panel monitor duplicated")?;        let mode = unsafe { duplication.GetDesc() };
        let (fw, fh) = (mode.ModeDesc.Width, mode.ModeDesc.Height);
        if fw == 0 || fh == 0 {
            return Err("duplication mode is empty".to_string());
        }
        let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut mi as *mut _) }.0 == 0 {
            return Err("GetMonitorInfoW failed".to_string());
        }
        let mirror = frame_texture(
            device,
            fw,
            fh,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            0,
        )
        .map_err(|e| format!("mirror texture failed: {e}"))?;
        Ok(Capture {
            duplication,
            mirror,
            frame_w: fw,
            frame_h: fh,
            origin_x: mi.rcMonitor.left,
            origin_y: mi.rcMonitor.top,
            monitor,
            protected_logged: false,
        })
    }
}

/// Backdrop statistics over the panel's own pixels, in encoded sRGB luma.
#[derive(Clone, Debug)]
struct BackdropStats {
    /// Darkest tenth of the sampled cells. Kept for the diagnostics line; the
    /// palette decision reads `tiles`, not this.
    p10: f32,
    /// Median cell; the wash and the ink ramp work from this.
    p50: f32,
    /// Mean luma of each cell of a `PALETTE_TILES` square grid, row-major. The
    /// palette is chosen by the worst tile, because a single percentile cannot
    /// describe a panel straddling a bright window and a dark desktop.
    tiles: Vec<f32>,
}

/// Worst-case contrast the given palette achieves over the backdrop's tiles, at
/// the strength the ink ramp would actually push the text to.
///
/// Everything is measured against the *drawn* surface, so the material matters:
/// acrylic paints `ACRYLIC_WASH_LIFT + a * ACRYLIC_WASH_GAIN` where the lens paints
/// `a`, and scoring acrylic with the lens alpha overstates contrast by up to 3x.
fn palette_worst_case(stats: &BackdropStats, light: bool, material: PanelMaterial) -> f32 {
    let mut worst = f32::INFINITY;
    for tile in &stats.tiles {
        let surface = surface_luma_at(*tile, material);
        let text = text_luma_at(light, ink_ramp(surface));
        worst = worst.min(contrast_ratio(text, surface));
    }
    if worst.is_finite() {
        worst
    } else {
        1.0
    }
}

/// The palette whose worst case is better, as `(dark, light)` scores.
fn palette_scores(stats: &BackdropStats, material: PanelMaterial) -> (f32, f32) {
    (
        palette_worst_case(stats, false, material),
        palette_worst_case(stats, true, material),
    )
}

/// Luma of the glass as the page sees it, for a backdrop at `luma`.
fn surface_luma_at(luma: f32, material: PanelMaterial) -> f32 {
    let (r, g, b, a) = wash_at(luma);
    let tint = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let a = drawn_alpha(a, material);
    (a * tint + (1.0 - a) * luma).clamp(0.0, 1.0)
}

/// The alpha the shader is handed for a wash alpha: the lens paints it as is,
/// acrylic lifts and scales it (`present_shader`).
fn drawn_alpha(a: f32, material: PanelMaterial) -> f32 {
    match material {
        PanelMaterial::Lens => a,
        PanelMaterial::Acrylic => ACRYLIC_WASH_LIFT + a * ACRYLIC_WASH_GAIN,
        // A solid fill replaces the backdrop entirely, so its alpha is 1 whatever
        // the wash alpha is: the strip is the surface, not a wash over one.
        PanelMaterial::Opaque => 1.0,
    }
}

/// Body text luma for a palette at a given `--glass-ink` strength (0-100).
fn text_luma_at(light: bool, ink: u8) -> f32 {
    let (base, target) = if light {
        (TEXT_LUMA_LIGHT, 0.0)
    } else {
        (TEXT_LUMA_DARK, 1.0)
    };
    base + (target - base) * (ink as f32 / 100.0)
}

/// WCAG 2.x contrast ratio between two encoded sRGB luma values. The luma is the
/// channel value for a neutral, so linearizing it is the same operation the
/// contrast formula applies to a grey pixel.
fn contrast_ratio(a: f32, b: f32) -> f32 {
    let linear = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (hi, lo) = {
        let (x, y) = (linear(a), linear(b));
        if x >= y { (x, y) } else { (y, x) }
    };
    (hi + 0.05) / (lo + 0.05)
}

/// Backdrop-driven material: the panel's own luma picks a light or dark
/// surface, and the tint always pushes the surface toward that material's
/// own extreme so text keeps its contrast.
struct Material {
    /// Smoothed median backdrop luma; None until the first frame.
    luma: Option<f32>,
    /// Smoothed darkest tenth of the backdrop. Diagnostics only now; the
    /// palette reads `tiles` (see `palette_worst_case`).
    floor: Option<f32>,
    /// Which material is on screen. The ink ramp and the palette score have to
    /// use the alpha that is actually drawn, or acrylic is scored as if it were
    /// the lens (CIQ-322).
    material: PanelMaterial,
    /// Worst-case contrast of each palette on the last frame, for the log line
    /// the owner checks against what is on screen.
    worst_dark: f32,
    worst_light: f32,
    /// Light surface + dark text (true) or dark surface + light text.
    light: bool,
    /// When the backdrop first disagreed with the palette, for the dwell.
    pending: Option<Instant>,
    /// When the palette last flipped, for the cooldown.
    flipped_at: Option<Instant>,
    /// The next frame decides outright - no smoothing, no dwell. Set by
    /// every fresh show: dwell guards against the backdrop changing
    /// while the panel is open, and frames only arrive when the desktop
    /// changes, so settling on open would leave the page palette
    /// seconds behind the glass.
    fresh: bool,
}

impl Material {
    /// Fold in one captured frame. Returns true when the material
    /// flipped - the caller tells the page, which swaps its palette.
    fn update(&mut self, pixels: &[u8]) -> bool {
        self.update_at(pixels, Instant::now())
    }

    /// `update` with the clock passed in, so the dwell and cooldown are
    /// testable without sleeping.
    fn update_at(&mut self, pixels: &[u8], now: Instant) -> bool {
        let Some(stats) = frame_stats(pixels) else {
            return false;
        };
        let (luma, floor) = match (self.luma, self.floor) {
            (Some(prev_luma), Some(prev_floor)) if !self.fresh => (
                prev_luma + (stats.p50 - prev_luma) * LUMA_EMA,
                prev_floor + (stats.p10 - prev_floor) * LUMA_EMA,
            ),
            _ => (stats.p50, stats.p10),
        };
        let settle = self.fresh;
        self.fresh = false;
        self.luma = Some(luma);
        self.floor = Some(floor);
        // Which palette wins on this frame, and by how much. The band between
        // them is the rest state: while a backdrop scores the two palettes within
        // `PALETTE_MARGIN` of each other nothing flips, which is what the old
        // LIGHT_PANEL_MIN/EXIT band did for a single threshold.
        let (dark, light) = palette_scores(&stats, self.material);
        self.worst_dark = dark;
        self.worst_light = light;
        let (current, other) = if self.light { (light, dark) } else { (dark, light) };
        let want = (other > current * PALETTE_MARGIN).then_some(!self.light);
        let Some(target) = want else {
            self.pending = None;
            return false;
        };
        if settle {
            self.pending = None;
            self.flipped_at = Some(now);
            self.light = target;
            return true;
        }
        if self
            .flipped_at
            .is_some_and(|at| now.duration_since(at) < PALETTE_COOLDOWN)
        {
            return false;
        }
        match self.pending {
            Some(since) if now.duration_since(since) >= PALETTE_DWELL => {
                self.pending = None;
                self.flipped_at = Some(now);
                self.light = target;
                true
            }
            Some(_) => false,
            None => {
                self.pending = Some(now);
                false
            }
        }
    }

    /// Luminance of the glass as the page sees it: the wash composited
    /// over the backdrop, with the alpha the running material actually paints.
    /// Used for both the palette decision and the ink ramp, so text and surface
    /// always agree on where the contrast is.
    fn surface_luma(&self) -> Option<f32> {
        self.luma
            .map(|luma| surface_luma_at(luma.clamp(0.0, 1.0), self.material))
    }

    /// Text-ink ramp, 0-100 in 5% steps: 0 keeps the palette's base
    /// colour, 100 pushes body text to pure white (dark glass) or black
    /// (light glass). Full at the balance point, where the base tokens
    /// alone fall under 4.5:1, and gone where the wash carries contrast
    /// on its own.
    fn ink(&self) -> u8 {
        self.surface_luma().map_or(0, ink_ramp)
    }

    /// Wash (r, g, b, a) over the current backdrop. Colour and alpha ease
    /// across the hysteresis band rather than stepping when the palette
    /// flips, so the composite under the text never jumps; `light` only
    /// picks the page palette.
    fn wash(&self) -> (f32, f32, f32, f32) {
        wash_at(self.luma.unwrap_or(0.5).clamp(0.0, 1.0))
    }
}

/// Wash (r, g, b, a) over a backdrop at `luma`. Colour and alpha ease across the
/// hysteresis band rather than stepping when the palette flips, so the composite
/// under the text never jumps.
fn wash_at(luma: f32) -> (f32, f32, f32, f32) {
    let luma = luma.clamp(0.0, 1.0);
    let floor = MATERIAL_SWITCH - MATERIAL_HYSTERESIS;
    let t = ((luma - floor) / (2.0 * MATERIAL_HYSTERESIS)).clamp(0.0, 1.0);
    // A dark material washes a bright backdrop and follows the
    // backdrop; a light one is the mirror of it. Blend both across
    // the band so the crossover is continuous.
    let alpha = |push: f32| TINT_MIN_ALPHA + (TINT_MAX_ALPHA - TINT_MIN_ALPHA) * push;
    let a = alpha(1.0 - luma) * (1.0 - t) + alpha(luma) * t;
    let mix = |dark: f32, light: f32| dark + (light - dark) * t;
    (
        mix(TINT_DARK.0, TINT_LIGHT.0),
        mix(TINT_DARK.1, TINT_LIGHT.1),
        mix(TINT_DARK.2, TINT_LIGHT.2),
        a,
    )
}

/// How far the text must travel from its palette base toward the pure
/// extreme (white on dark glass, black on light glass), 0-100 in 5%
/// steps. Peaks at the contrast balance and fades out `INK_SPAN` away.
fn ink_ramp(surface: f32) -> u8 {
    let k = (1.0 - (surface - PALETTE_BALANCE).abs() / INK_SPAN).clamp(0.0, 1.0);
    ((k * 20.0).round() as u8) * 5
}

/// Percentiles and tile means of the backdrop's own luminance. A full-panel frame
/// is sampled every 16th pixel; the 16x16 statistics surface is small enough to
/// read completely. Neither a mean nor a percentile can tell a uniform mid-grey
/// from a half-dark window, and a percentile cannot tell "dark somewhere" from
/// "bright where the text is" - that is what the tile grid is for: the palette is
/// scored by its worst tile, not by the darkest cell of the whole panel (CIQ-322).
fn frame_stats(pixels: &[u8]) -> Option<BackdropStats> {
    let step = if pixels.len() <= (SAMPLE_W * SAMPLE_H * 4) as usize {
        4
    } else {
        64
    };
    let rows = if pixels.len() <= (SAMPLE_W * SAMPLE_H * 4) as usize {
        SAMPLE_H as usize
    } else {
        // A full frame sampled at 64 bytes steps across its width.
        0
    };
    let mut cells: Vec<f32> = Vec::with_capacity(SAMPLE_W as usize * SAMPLE_H as usize);
    let mut i = 0usize;
    while i + 2 < pixels.len() {
        let (b, g, r) = (
            pixels[i] as f32,
            pixels[i + 1] as f32,
            pixels[i + 2] as f32,
        );
        cells.push((0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0);
        i += step;
    }
    if cells.is_empty() {
        return None;
    }
    // Tile grid, read off the sample before it is sorted.
    let per_row = if rows > 0 {
        (cells.len() / rows).max(1)
    } else {
        (cells.len() as f64).sqrt().round().max(1.0) as usize
    };
    let mut tiles = Vec::with_capacity(PALETTE_TILES * PALETTE_TILES);
    let rows_total = if rows > 0 {
        rows
    } else {
        (cells.len() + per_row - 1) / per_row
    };
    for ty in 0..PALETTE_TILES {
        for tx in 0..PALETTE_TILES {
            let y0 = ty * rows_total / PALETTE_TILES;
            let y1 = ((ty + 1) * rows_total / PALETTE_TILES).max(y0 + 1);
            let x0 = tx * per_row / PALETTE_TILES;
            let x1 = ((tx + 1) * per_row / PALETTE_TILES).max(x0 + 1);
            let mut sum = 0.0f32;
            let mut n = 0usize;
            for y in y0..y1.min(rows_total) {
                for x in x0..x1.min(per_row) {
                    if let Some(v) = cells.get(y * per_row + x) {
                        sum += *v;
                        n += 1;
                    }
                }
            }
            if n > 0 {
                tiles.push(sum / n as f32);
            }
        }
    }
    cells.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let at = |q: f32| {
        let idx = ((cells.len() - 1) as f32 * q).round() as usize;
        cells[idx.min(cells.len() - 1)]
    };
    Some(BackdropStats {
        p10: at(0.10),
        p50: at(0.50),
        tiles,
    })
}

/// Panel rect minus monitor origin, clamped to the frame. Zero area
/// when the panel sits off the duplicated output.
fn clamp_panel_box(
    mx: i32,
    my: i32,
    mw: u32,
    mh: u32,
    ox: i32,
    oy: i32,
    fw: u32,
    fh: u32,
) -> (u32, u32, u32, u32) {
    let x0 = (mx - ox).max(0).min(fw as i32) as u32;
    let y0 = (my - oy).max(0).min(fh as i32) as u32;
    let x1 = (mx - ox + mw as i32).max(0).min(fw as i32) as u32;
    let y1 = (my - oy + mh as i32).max(0).min(fh as i32) as u32;
    (
        x0,
        y0,
        x1.saturating_sub(x0),
        y1.saturating_sub(y0),
    )
}

/// Where a clamped crop is copied in the effect source.
///
/// The crop box is clamped to the output; a box that ran off the top-left is
/// copied shifted by the amount it was clamped, so the surface lands where the
/// shader reads it. Collapsing the shift to zero (the `want.max(0)` this used to
/// carry) sampled `pad` device pixels *below* the surface at a screen edge - a
/// 30 px bar at the top showed the app window behind it, not the desktop under
/// the reserved strip.
fn clamp_offset(clamped: u32, want: i32) -> u32 {
    (clamped as i32 - want).max(0) as u32
}

static PROBE_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
fn probe_once(tag: &str) {
    if let Ok(mut g) = PROBE_AT.lock() {
        let now = std::time::Instant::now();
        if g.map_or(true, |t| now.duration_since(t).as_millis() > 500) {
            *g = Some(now);
            crate::logging::info(&format!("[nex][bar] hover hits {tag}"));
        }
    }
}

/// Clip the bar's glass window to the strip itself.
///
/// The buffer runs `SHADOW_MARGIN` below the surface for the contact shadow,
/// and on a full-width bar that band lands squarely on the title bar of the
/// app pushed below the reserve: the shadow slab is painted over it and its
/// hit region sits in front of it. The region ends at the strip's bottom edge,
/// so nothing is drawn over the app and a click in that band falls through.
fn clip_bar_glass_region(hwnd: isize, w: u32, visible_h: u32) {
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    unsafe {
        let region = CreateRectRgn(0, 0, w as i32, visible_h as i32);
        if region.is_null() {
            return;
        }
        if SetWindowRgn(hwnd as _, region, 1) == 0 {
            DeleteObject(region);
        }
    }
}

unsafe extern "system" fn glass_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        HTTRANSPARENT, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, SetCursor, WM_MOUSEACTIVATE,
        WM_NCHITTEST, WM_SETCURSOR,
    };
    unsafe {
        match msg {
            // Paint and nothing else: the strip must never take a hover or a click
            // from the app behind it. `WS_EX_TRANSPARENT` alone did not hold on a
            // composition (`NOREDIRECTIONBITMAP`) top-level window - the pointer
            // still got the busy glyph and a click still landed - so the pass
            // through is stated here rather than inferred from the ex-style.
            WM_NCHITTEST => {
                probe_once("glass");
                LRESULT(HTTRANSPARENT as isize)
            }
            // A click on the strip must not activate it, which is what repainted
            // the page opaque black under the semi-transparent material.
            WM_MOUSEACTIVATE => {
                crate::logging::info("[nex][bar] glass got WM_MOUSEACTIVATE");
                LRESULT(MA_NOACTIVATE as isize)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
                crate::logging::info("[nex][bar] glass got WM_LBUTTONDOWN - hit-test not passing");
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_ACTIVATE => {
                crate::logging::info("[nex][bar] glass got WM_ACTIVATE");
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SETCURSOR => {
                // Never the busy/app-starting glyph over the strip.
                if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                    let _ = SetCursor(Some(arrow));
                }
                LRESULT(1)
            }
            windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn last_error_code() -> u32 {
    unsafe { windows::Win32::Foundation::GetLastError().0 }
}

pub(crate) fn physical_px(logical: f64, scale: f64) -> u32 {
    ((logical * scale).round() as u32).max(1)
}

/// Align a max-size glass window to the main panel: same top-left,
/// ordered directly below it, never activating. Shared by the host
/// (grow path) and the worker (position follows).
fn align_glass_to_main(glass: HWND, main_sys: isize, w: u32, h: u32) -> Option<(u32, u32)> {
    let (x, y) = main_origin(main_sys)?;
    let (w, h) = (w + SHADOW_MARGIN * 2, h + SHADOW_MARGIN * 2);
    let main = HWND(main_sys as *mut std::ffi::c_void);
    if let Err(error) = unsafe {
        SetWindowPos(
            glass,
            Some(main),
            x - SHADOW_MARGIN as i32,
            y - SHADOW_MARGIN as i32,
            w as i32,
            h as i32,
            SWP_NOACTIVATE,
        )
    } {
        crate::logging::warn(&format!("[nex][refract] align failed: {error:?}"));
        return None;
    }
    Some((w, h))
}

/// Client origin on screen. Size deliberately excluded: tao applies
/// set_inner_size async, so the live rect lags the request.
fn main_origin(main_sys: isize) -> Option<(i32, i32)> {
    let hwnd = HWND(main_sys as *mut std::ffi::c_void);
    let mut origin = POINT { x: 0, y: 0 };
    if unsafe { ClientToScreen(hwnd, &mut origin) }.0 == 0 {
        return None;
    }
    Some((origin.x, origin.y))
}

fn main_rect(main_sys: isize) -> Option<(i32, i32, u32, u32)> {
    // Client rect mapped to screen, not extended frame bounds: DWM's
    // extended bounds can include invisible shadow margins (asymmetric
    // — observed as glass spilling past the panel's left edge), and
    // GetWindowRect has the same shadow problem in reverse. The client
    // area is exactly the visible panel in every mode.
    let hwnd = HWND(main_sys as *mut std::ffi::c_void);
    let mut client: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return None;
    }
    let mut origin = POINT { x: 0, y: 0 };
    if unsafe { ClientToScreen(hwnd, &mut origin) }.0 == 0 {
        return None;
    }
    let (w, h) = (
        (client.right - client.left).max(1),
        (client.bottom - client.top).max(1),
    );
    Some((origin.x, origin.y, w as u32, h as u32))
}

#[cfg(test)]
mod tests {
    use super::{
        bar_corner_radius, bar_lens_range, clamp_panel_box, desktop_recent, display_frame_cap_ms, frame_stats, glass_region_size,
        ink_ramp, palette_scores, pass_plan, refresh_wait_ms, swell_bend,
        swell_pass_due, swell_wants_mirror, GeometryCache, Material, PanelMaterial, Pass, ShowCycle,
        capture_retry_backoff_ms, contrast_ratio, fallback_due, recovery_complete,
        CAPTURE_FALLBACK_MS, DESKTOP_RECENT_MS, HIDDEN_CAPTURE_FALLBACK_MS,
        HIDDEN_FAST_RETRY_MS, HIDDEN_FAST_RETRY_WINDOW_MS, capture_retry_delay_ms,
        device_is_wrong, rebuild_allowed, ENGINE_REBUILD_COOLDOWN_MS,
        GEOMETRY_CACHE_DEPTH, RECOVERY_FRAMES, RECOVERY_STABLE_MS,
        sample_is_black, BlackoutGuard, BLACKOUT_FRAMES, BLACKOUT_SETTLE_MS,
        HIDDEN_POLL_MS, INK_SPAN, MATERIAL_HYSTERESIS, MATERIAL_SWITCH, MIN_FRAME_MS,
        PALETTE_BALANCE, PALETTE_COOLDOWN, PALETTE_DWELL, PALETTE_MARGIN,
        SHOW_REFRESH_WAIT_MS, SWELL_MS, SWELL_START, TINT_MAX_ALPHA, TINT_MIN_ALPHA,
        BLUR_PAD, Geom,
    };
    use std::time::{Duration, Instant};

    fn bgra(b: u8, g: u8, r: u8, pixels: usize) -> Vec<u8> {
        (0..pixels).flat_map(|_| [b, g, r, 255]).collect()
    }

    fn gray(level: u8, pixels: usize) -> Vec<u8> {
        bgra(level, level, level, pixels)
    }

    #[test]
    #[test]
    fn the_strip_lens_never_reaches_past_its_own_height() {
        // A 1920x30 strip: `lens_range` sizes the bezel off min(w, h), so without
        // the clamp the bend samples past the top of the desktop instead of the
        // edge the bar hangs from.
        let range = bar_lens_range(1920, 30, 1.0);
        assert!(range <= 30.0, "strip lens reaches {range}px past a 30px band");
        assert!(range >= 1.0, "a zero band bends nothing");
        // Fractional scaling must not let it grow past the strip either.
        let scaled = bar_lens_range(1920, 30, 1.5);
        assert!(scaled <= 30.0 / 1.5 + 0.01, "scale changed the clamp: {scaled}");
    }

    #[test]
    fn the_strip_rounds_only_its_bottom_edge() {
        // The top is the screen edge: rounding it would show the desktop through
        // the pane where the reserve exists to cover it. Only the bottom rounds,
        // and never more than half the strip.
        let r = bar_corner_radius(30);
        assert!(r <= 15.0, "radius {r} eats a 30px strip");
        assert!(r <= super::CORNER_RADIUS, "the strip rounds more than the panel");
        assert!(bar_corner_radius(4) > 0.0, "a thin strip must not go unrounded");
    }

    #[test]
    fn a_thin_surface_carries_pads_scaled_to_its_height() {
        // The panel's pads (44 shadow / 58 blur) over a 30px strip put a band
        // over the app and shifted the crop 14px down from where the window
        // margin put it. The bar's pads are proportional, small enough to stay
        // inside the strip's own band, and equal so crop and margin agree.
        let bar = Geom::bar(30);
        assert!(
            bar.shadow < Geom::panel().shadow,
            "bar shadow {} is not smaller than the panel's",
            bar.shadow
        );
        assert!(bar.blur_pad < Geom::panel().blur_pad);
        assert_eq!(bar.shadow, bar.blur_pad, "crop and window margin must agree");
        assert!(bar.shadow <= 30 / 2, "pad {} reaches past half the strip", bar.shadow);
        // Taller strips get no smaller, and never exceed the cap.
        assert!(Geom::bar(60).blur_pad >= bar.blur_pad);
        // The panel's geometry is exactly the constants the material was tuned on.
        assert_eq!(Geom::panel().shadow, super::SHADOW_MARGIN);
        assert_eq!(Geom::panel().blur_pad, super::BLUR_PAD);
    }

    #[test]
    fn a_surface_at_the_screen_top_copies_at_its_true_offset() {
        // A 30px bar flush with the top of a 1920x1080 output: the crop wants to
        // start BLUR_PAD above the screen, clamps to row 0, and must be copied
        // shifted down by that pad so the strip lands where the shader reads it.
        // Collapsing that shift is the slice of the app window the owner saw.
        let pad = BLUR_PAD as i32;
        let (_, by, _, bh) = clamp_panel_box(
            0,
            -pad,
            1920 + BLUR_PAD * 2,
            30 + BLUR_PAD * 2,
            0,
            0,
            1920,
            1080,
        );
        assert_eq!(by, 0, "the crop clamps to the top row");
        let dy = super::clamp_offset(by, -pad);
        assert_eq!(dy, pad as u32, "the copy must shift in by the pad");
        // The shifted copy still fits the source texture: dy + bh <= panel + 2*pad.
        assert!(
            dy + bh <= 30 + BLUR_PAD * 2,
            "shifted crop {dy}+{bh} overruns the source"
        );
        // Away from the edge nothing clamps, so nothing shifts.
        assert_eq!(super::clamp_offset(100, 100), 0);
    }

    fn optics_keep_center_neutral_and_bend_the_rim_at_the_edge() {
        // Wide enough that the band ends before the middle (the map is built
        // for the real 760x520 panel, not for this size).
        let (w, h) = (480, 320);
        let map = super::bezel_bytes(w, h);
        let pixel = |x: usize, y: usize| &map[(y * w + x) * 4..(y * w + x) * 4 + 4];
        // The middle of the pane is not displaced at all: no shift, no RGB
        // split (there is no dispersion in the shipped look).
        let centre = pixel(w / 2, h / 2);
        assert_eq!(centre[1], 128, "center green: {centre:?}");
        assert_eq!(centre[2], 128, "center red: {centre:?}");
        assert_eq!(centre[3], 255);
        // A cell holds shift / range, so the rim's own shift is readable
        // straight out of the red channel. Which way it reads is the model
        // choice: outward borrows the desktop beyond the pane, inward pulls the
        // pane's own backdrop toward the edge.
        let left = pixel(1, h / 2);
        let right = pixel(w - 2, h / 2);
        if super::SAMPLE_OUTWARD {
            assert!(left[2] < 96, "left edge must read outward: {}", left[2]);
            assert!(right[2] > 160, "right edge must read outward: {}", right[2]);
        } else {
            assert!(left[2] > 160, "left edge must read inward: {}", left[2]);
            assert!(right[2] < 96, "right edge must read inward: {}", right[2]);
        }
        // Frost is one value over the whole pane: even, so no depth can read
        // as a blurrier strip than its neighbour.
        assert_eq!(left[0], centre[0], "frost must be even at the rim");
        let range = super::lens_range(w as u32, h as u32, 1.0);
        // Three channels, three slightly different shifts: real dispersion is
        // a few percent, ordered red over green over blue.
        let scales = super::dispersion_scales(1.0, range);
        let bend = super::bend_scale(range);
        assert!(scales[0] > scales[1] && scales[1] > scales[2]);
        // 5% per channel is the tuned fringe: enough to see a rim split into
        // colour, far below the shift itself so the bend does not rainbow apart.
        for scale in scales {
            assert!((scale - bend).abs() < bend * 0.08, "dispersion must stay a fringe");
        }
        assert_eq!(super::dispersion_scales(0.0, range), [0.0; 3]);
        let matrix = super::saturation_matrix(super::SATURATION);
        for output in 0..3 {
            let neutral: f32 = (0..3).map(|input| matrix[input * 4 + output] * 0.5).sum();
            assert!((neutral - 0.5).abs() < 0.0001, "vibrancy must preserve gray");
        }
        // The pane must be frosted, and not so hard that the rim's own pass is
        // pointless: the frost is what carries text legibility, the rim blur is
        // what keeps the bend readable.
        // Clear glass: the desktop has to stay recognisable through it, so the
        // frost is a small share of a small blur. The edge optics carry the
        // material, the frost only stops the pane looking like a cut-out hole.
        assert!(
            super::FROST >= 0.1 && super::FROST <= 0.35,
            "the frost must not fog the pane: {}",
            super::FROST
        );
        assert!(
            super::BLUR_STDDEV <= 2.5,
            "glass bends the image, it does not sand it down: {}",
            super::BLUR_STDDEV
        );
        // The two layers that make the edge read as a body rather than a tinted
        // sheet, checked as shapes so a retune cannot silently remove them.
        let band = 56.0;
        assert_eq!(super::fresnel_band(0.0, band), 1.0, "the border is a mirror");
        assert_eq!(super::fresnel_band(band, band), 0.0, "the middle transmits");
        assert!(super::fresnel_band(band * 0.5, band) < 0.2, "fresnel stays in the rim");
        let mut previous = super::fresnel_band(0.0, band);
        for step in 1..=10 {
            let current = super::fresnel_band(step as f32 / 10.0 * band, band);
            assert!(current <= previous, "fresnel must fall away from the edge");
            previous = current;
        }
        // A highlight sits on the border, is a few px wide, and fades toward the
        // corners so a lit edge reads as a spot, not an outlined rectangle.
        assert!(super::specular_streak(0.0, 0.5, band) > 0.9, "peak on the border");
        assert!(
            super::specular_streak(6.0, 0.5, band) < 0.05,
            "the highlight must not smear across the band"
        );
        assert!(
            super::specular_streak(0.0, 0.0, band) < 0.05,
            "it must fade out at the corner"
        );
    }

    /// Real effect-graph readback. Explicit opt-in: needs a Windows GPU and
    /// creates a cloaked test HWND, never captures or reads the desktop.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn optical_graph_gpu_readback() {
        use super::*;
    use std::time::Instant;
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
        let window = GlassWindow::create(0, 160, 96).expect("cloaked probe window");
        let result = (|| -> Result<(), String> {
            let mut engine = Engine::build_for_test(
                window.hwnd(),
                160 + SHADOW_MARGIN * 2,
                96 + SHADOW_MARGIN * 2,
                160,
                96,
            )?;
            let (w, h) = (160 + BLUR_PAD * 2, 96 + BLUR_PAD * 2);
            // GPU frame path: copy a known desktop crop into the source
            // texture, then verify the statistics readback sees it. This
            // is the production route (no CPU upload between capture and
            // effects), not just the offscreen optical draw.
            {
                let mut desktop_px = Vec::with_capacity((w * h * 4) as usize);
                for y in 0..h {
                    for x in 0..w {
                        let x_hi = x >= w / 2;
                        let y_hi = y >= h / 2;
                        let px = match (x_hi, y_hi) {
                            (false, false) => [0u8, 0, 255, 255],
                            (true, false) => [0, 255, 0, 255],
                            (false, true) => [255, 0, 0, 255],
                            (true, true) => [255, 255, 255, 255],
                        };
                        desktop_px.extend_from_slice(&px);
                    }
                }
                let desktop = frame_texture(
                    &engine.device,
                    w,
                    h,
                    D3D11_USAGE_DEFAULT,
                    D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    0,
                )?;
                let resource: ID3D11Resource = desktop
                    .cast()
                    .map_err(|e| format!("probe desktop QI failed: {e:?}"))?;
                unsafe {
                    engine.context.UpdateSubresource(
                        &resource,
                        0,
                        None,
                        desktop_px.as_ptr() as *const _,
                        w * 4,
                        0,
                    );
                }
                engine.copy_crop(&desktop, 0, 0, w, h, 0, 0)?;
                let sample = engine.sample_backdrop().ok_or("no sample")?;
                let at = |x: u32, y: u32| {
                    let i = ((y * SAMPLE_W + x) * 4) as usize;
                    [sample[i], sample[i + 1], sample[i + 2], sample[i + 3]]
                };
                // Orientation matters: the statistics grid must line up
                // with the page. TL red, TR green, BL blue, BR white.
                let tl = at(1, 1);
                let tr = at(SAMPLE_W - 2, 1);
                let bl = at(1, SAMPLE_H - 2);
                let br = at(SAMPLE_W - 2, SAMPLE_H - 2);
                assert!(tl[2] > 200 && tl[0] < 40, "TL must be red: {tl:?}");
                assert!(tr[1] > 200, "TR must be green: {tr:?}");
                assert!(bl[0] > 200, "BL must be blue: {bl:?}");
                assert!(
                    br.iter().take(3).all(|c| *c > 200),
                    "BR must be white: {br:?}"
                );
            }
            let target = unsafe { engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: 160, height: 96 }, None, 0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET),
            ) }.map_err(|e| format!("probe target: {e:?}"))?;
            let readback = unsafe { engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: 160, height: 96 }, None, 0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            ) }.map_err(|e| format!("probe readback: {e:?}"))?;
            let draw = |pixels: &[u8], bend: f32| -> Result<Vec<u8>, String> {
                engine.upload_source(pixels, w, h)?;
                engine.set_bend(bend);
                unsafe {
                    engine.d2d.SetTarget(&target);
                    engine.d2d.BeginDraw();
                    engine.d2d.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
                    let rect = D2D_RECT_F {
                        left: BLUR_PAD as f32, top: BLUR_PAD as f32,
                        right: (BLUR_PAD + 160) as f32, bottom: (BLUR_PAD + 96) as f32,
                    };
                    engine.d2d.DrawImage(&effect_output(&engine.optical_output)?, None, Some(&rect),
                        D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
                    engine.d2d.EndDraw(None, None).map_err(|e| format!("probe draw: {e:?}"))?;
                    engine.d2d.SetTarget(None);
                    readback.CopyFromBitmap(None, &target, None).map_err(|e| format!("probe copy: {e:?}"))?;
                    let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).map_err(|e| format!("probe map: {e:?}"))?;
                    let mut out = Vec::with_capacity(160 * 96 * 4);
                    for y in 0..96 {
                        out.extend_from_slice(std::slice::from_raw_parts(mapped.bits.add(y * mapped.pitch as usize), 160 * 4));
                    }
                    readback.Unmap().map_err(|e| format!("probe unmap: {e:?}"))?;
                    Ok(out)
                }
            };
            let flat = draw(&gray(128, (w * h) as usize), 1.0)?;
            for point in [(80, 48), (3, 48), (156, 48)] {
                let i = (point.1 * 160 + point.0) * 4;
                assert!(flat[i..i + 3].iter().all(|c| (126..=130).contains(c)), "neutral graph: {:?}", &flat[i..i + 4]);
                assert_eq!(flat[i + 3], 255, "RGB composition must stay opaque");
            }
            let mut ramp = Vec::with_capacity((w * h * 4) as usize);
            for _ in 0..h {
                for x in 0..w {
                    let level = ((x as f32 - BLUR_PAD as f32) * 4.0 + 48.0).clamp(0.0, 255.0).round() as u8;
                    ramp.extend_from_slice(&[level, level, level, 255]);
                }
            }
            let bent = draw(&ramp, 1.0)?;
            let flat = draw(&ramp, 0.0)?;
            let edge = (48 * 160 + 3) * 4;
            let center = (48 * 160 + 80) * 4;
            assert!(bent[edge + 2] > flat[edge + 2], "left edge must sample inward");
            assert!(bent[edge + 2] > bent[edge], "red bends further than blue: {:?}", &bent[edge..edge + 4]);
            assert!(bent[center + 2].abs_diff(bent[center]) <= 1, "center must not split");
            let mut stripes = Vec::with_capacity((w * h * 4) as usize);
            for _ in 0..h { for x in 0..w {
                let level = if x % 16 < 8 { 32 } else { 224 };
                stripes.extend_from_slice(&[level, level, level, 255]);
            } }
            let blurred = draw(&stripes, 0.0)?;
            let contrast = |y: usize| {
                let row: Vec<i32> = (48..112).map(|x| blurred[(y * 160 + x) * 4] as i32).collect();
                row.iter().max().unwrap() - row.iter().min().unwrap()
            };
            assert!(contrast(48) > contrast(2) + 20, "center must retain more detail than rim");
            let start = Instant::now();
            for _ in 0..30 { draw(&stripes, 1.0)?; }
            eprintln!("optical graph probe 160x96: {:.2}ms/frame including GPU readback", start.elapsed().as_secs_f64() * 1000.0 / 30.0);
            // Panel-size content rebuild: the show path pays this on the pass
            // that resizes the panel (60 -> settled height), and the reveal
            // waits for the frame it produces.
            let start = Instant::now();
            engine.panel_w = 700;
            engine.panel_h = 60;
            engine.rebuild_content()?;
            let small = start.elapsed().as_secs_f64() * 1000.0;
            let start = Instant::now();
            engine.panel_h = 441;
            engine.rebuild_content()?;
            eprintln!(
                "content rebuild: 700x60 {small:.2}ms, 700x441 {:.2}ms",
                start.elapsed().as_secs_f64() * 1000.0
            );
            // The show cycle re-lays both boxes, and the reveal waits for the
            // frame that comes out of the second one. With the geometry cache
            // a repeat box is the capture source only.
            let start = Instant::now();
            engine.panel_h = 60;
            engine.rebuild_content()?;
            let warm_bar = start.elapsed().as_secs_f64() * 1000.0;
            let start = Instant::now();
            engine.panel_h = 441;
            engine.rebuild_content()?;
            eprintln!(
                "cached content rebuild: 700x60 {warm_bar:.2}ms, 700x441 {:.2}ms",
                start.elapsed().as_secs_f64() * 1000.0
            );
            let start = Instant::now();
            engine.panel_w = 700;
            engine.panel_h = 441;
            engine.resize_buffers(700 + SHADOW_MARGIN * 2, 441 + SHADOW_MARGIN * 2)?;
            eprintln!("full-panel content rebuild+buffer growth: {:.2}ms", start.elapsed().as_secs_f64() * 1000.0);
            // Production per-frame path: frames already live on the GPU
            // (copy_crop); only the 16x16 statistics cross back.
            let pixels = gray(128, ((700 + BLUR_PAD * 2) * (441 + BLUR_PAD * 2)) as usize);
            engine.upload_source(&pixels, 700 + BLUR_PAD * 2, 441 + BLUR_PAD * 2)?;
            let material = settled(Some(0.5), false);
            let start = Instant::now();
            for _ in 0..30 {
                let sample = engine.sample_backdrop().ok_or("no sample")?;
                engine.update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)?;
                engine.present(&material, 1.0)?;
            }
            eprintln!("full material 700x441: {:.2}ms/frame CPU submission+Present (not GPU completion)", start.elapsed().as_secs_f64() * 1000.0 / 30.0);
            Ok(())
        })();
        unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(window.hwnd()); }
        result.expect("optical GPU probe");
    }

    /// Full-frame budget for a visible panel: CPU submission and GPU
    /// completion kept apart, static backdrop against a moving one, at the
    /// settled panel and at `MAX_HEIGHT` (the tallest the host asks for).
    /// Reports p50/p95 plus the first show at a fresh size, which is the
    /// frame the reveal waits on.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn full_frame_perf_report() {
        use super::*;
        use windows::Win32::Graphics::Direct3D11::{
            ID3D11Asynchronous, ID3D11Query, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
        };

        const FRAMES: usize = 120;
        const WARM: usize = 20;

        fn pct(mut v: Vec<f64>, p: f64) -> f64 {
            if v.is_empty() {
                return 0.0;
            }
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            v[((v.len() - 1) as f64 * p).round() as usize]
        }

        fn ms(t: Instant) -> f64 {
            t.elapsed().as_secs_f64() * 1000.0
        }

        /// Desktop-ish backdrop: alternating bright blocks with dark
        /// "text" bars, so the downsample has real contrast to read.
        fn desktop_pixels(w: u32, h: u32) -> Vec<u8> {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    let cell = ((x / 24) + (y / 24)) % 2 == 0;
                    let text = y % 24 < 5 && x % 40 < 28;
                    let v = if text {
                        28
                    } else if cell {
                        236
                    } else {
                        176
                    };
                    out.extend_from_slice(&[v, v, v, 255]);
                }
            }
            out
        }

        fn wait_gpu(ctx: &ID3D11DeviceContext, query: &ID3D11Asynchronous) -> Result<(), String> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                // S_FALSE (still pending) surfaces as Err; only a timeout is fatal.
                if unsafe { ctx.GetData(query, None, 0, 0) }.is_ok() {
                    return Ok(());
                }
                if Instant::now() > deadline {
                    return Err("GPU completion wait timed out".to_string());
                }
                std::hint::spin_loop();
            }
        }

        let material = settled(Some(0.5), false);
        let fake_sample: Vec<u8> = (0..(SAMPLE_W * SAMPLE_H) as usize)
            .flat_map(|i| {
                let v = if i % 3 == 0 { 40 } else { 210 };
                [v, v, v, 255]
            })
            .collect();
        // 700x441 is the settled list box; 700x680 is MAX_HEIGHT at 100%.
        for (pw, ph) in [(700u32, 441u32), (700u32, 680u32)] {
            let window = GlassWindow::create(0, pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2)
                .expect("cloaked perf window");
            let result = (|| -> Result<(), String> {
                let mut engine = Engine::build_for_test(
                    window.hwnd(),
                    pw + SHADOW_MARGIN * 2,
                    ph + SHADOW_MARGIN * 2,
                    pw,
                    ph,
                )?;
                // Stands in for the duplication mirror: panel box plus slack
                // to scroll through, so the moving case really moves.
                let (ew, eh) = (pw + BLUR_PAD * 2, ph + BLUR_PAD * 2);
                let (dw, dh) = (ew + 96, eh);
                let desktop = frame_texture(
                    &engine.device,
                    dw,
                    dh,
                    D3D11_USAGE_DEFAULT,
                    D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    0,
                )?;
                {
                    let px = desktop_pixels(dw, dh);
                    let resource: ID3D11Resource = desktop
                        .cast()
                        .map_err(|e| format!("desktop QI failed: {e:?}"))?;
                    unsafe {
                        engine.context.UpdateSubresource(
                            &resource,
                            0,
                            None,
                            px.as_ptr() as *const _,
                            dw * 4,
                            0,
                        );
                    }
                }

                // First show: no geometry cached for this box yet, then the
                // frame the reveal waits for.
                let cold = Instant::now();
                engine.rebuild_content()?;
                engine.copy_crop(&desktop, 8, 0, ew, eh, 0, 0)?;
                let sample = engine.sample_backdrop().ok_or("no sample")?;
                engine.update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)?;
                engine.present(&material, SWELL_START)?;
                let first_show = ms(cold);

                let mut raw: Option<ID3D11Query> = None;
                unsafe {
                    engine
                        .device
                        .CreateQuery(
                            &D3D11_QUERY_DESC {
                                Query: D3D11_QUERY_EVENT,
                                MiscFlags: 0,
                            },
                            Some(&mut raw as *mut _),
                        )
                        .map_err(|e| format!("event query failed: {e:?}"))?;
                }
                let query: ID3D11Asynchronous = raw
                    .ok_or("event query was not created")?
                    .cast()
                    .map_err(|e| format!("query cast failed: {e:?}"))?;

                let mut line = format!(
                    "glass frame {pw}x{ph}: first_show={first_show:.2}ms (cold rebuild + reveal frame)"
                );
                for moving in [false, true] {
                    let (mut submit, mut full, mut gpu) =
                        (Vec::new(), Vec::new(), Vec::new());
                    for i in 0..(FRAMES + WARM) {
                        let bx = if moving { 8 + (i % 80) as u32 } else { 8 };
                        let bend = if moving {
                            SWELL_START + (1.0 - SWELL_START) * (i % 32) as f32 / 31.0
                        } else {
                            1.0
                        };
                        // CPU submission only: crop, tint upload, draw, present.
                        let t = Instant::now();
                        engine.copy_crop(&desktop, bx, 0, ew, eh, 0, 0)?;
                        engine.update_local_tint(&fake_sample, SAMPLE_W, SAMPLE_H, &material)?;
                        engine.present(&material, bend)?;
                        let submitted = ms(t);
                        // Production frame: the 16x16 statistics cross back too,
                        // which is the frame's built-in CPU/GPU sync point.
                        let t = Instant::now();
                        engine.copy_crop(&desktop, bx, 0, ew, eh, 0, 0)?;
                        let sample = engine.sample_backdrop().ok_or("no sample")?;
                        engine.update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)?;
                        engine.present(&material, bend)?;
                        let frame = ms(t);
                        // Same frame, then wait for the GPU to finish it.
                        let t = Instant::now();
                        engine.copy_crop(&desktop, bx, 0, ew, eh, 0, 0)?;
                        let sample = engine.sample_backdrop().ok_or("no sample")?;
                        engine.update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)?;
                        engine.present(&material, bend)?;
                        unsafe { engine.context.End(&query) };
                        wait_gpu(&engine.context, &query)?;
                        let completed = ms(t);
                        if i < WARM {
                            continue;
                        }
                        submit.push(submitted);
                        full.push(frame);
                        gpu.push(completed);
                    }
                    let label = if moving { "moving" } else { "static" };
                    line.push_str(&format!(
                        "\n  {label:<6} submit p50={:5.2} p95={:5.2} | frame p50={:5.2} p95={:5.2} | gpu p50={:5.2} p95={:5.2} | fps(p95)={:5.1}",
                        pct(submit.clone(), 0.5),
                        pct(submit.clone(), 0.95),
                        pct(full.clone(), 0.5),
                        pct(full.clone(), 0.95),
                        pct(gpu.clone(), 0.5),
                        pct(gpu.clone(), 0.95),
                        1000.0 / pct(gpu, 0.95).max(0.001),
                    ));
                    // The settled panel is the common case: its p95 has to fit
                    // under the runtime's 16 ms frame cap or the glass is the
                    // thing the user feels.
                    if !moving && ph == 441 {
                        assert!(
                            pct(full, 0.95) < MIN_FRAME_MS as f64,
                            "settled panel frame p95 must fit the {MIN_FRAME_MS}ms cap: {line}"
                        );
                    }
                }
                eprintln!("{line}");
                Ok(())
            })();
            unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(window.hwnd()); }
            result.expect("full frame perf probe");
        }
    }

    /// Feed frames at one level; returns how many flips were reported.
    /// Material with nothing pending and nothing holding a flip back.
    fn settled(luma: Option<f32>, light: bool) -> Material {
        Material {
            luma,
            floor: luma,
            material: PanelMaterial::Lens,
            worst_dark: 0.0,
            worst_light: 0.0,
            light,
            pending: None,
            flipped_at: None,
            fresh: false,
        }
    }

    /// `settled` on the acrylic material, for the places where the drawn alpha is
    /// the thing under test.
    fn settled_acrylic(luma: Option<f32>, light: bool) -> Material {
        Material {
            material: PanelMaterial::Acrylic,
            ..settled(luma, light)
        }
    }

    /// A frame that is `bright` everywhere except a strip of `dark` covering the
    /// last `dark_rows` of `rows`.
    fn bright_with_dark_strip(bright: u8, dark: u8, rows: usize, dark_rows: usize) -> Vec<u8> {
        let per_row = 16;
        let mut out = Vec::with_capacity(rows * per_row * 4);
        for y in 0..rows {
            let level = if y >= rows - dark_rows { dark } else { bright };
            out.extend(gray(level, per_row));
        }
        out
    }

    /// Feed `level` frames `step` apart from `from`. Returns the moment the
    /// palette flipped, if it did within `frames` of them. The luma is
    /// smoothed, so a single frame is never enough to settle a new level.
    fn feed(
        m: &mut Material,
        level: u8,
        from: Instant,
        step: Duration,
        frames: u32,
    ) -> Option<Instant> {
        (1..=frames).find_map(|i| {
            let now = from + step * i;
            m.update_at(&gray(level, 64), now).then_some(now)
        })
    }

    /// Whether four seconds of a backdrop at `level` moves the palette to
    /// the light side (dark text) or away from it.
    fn reaches(level: u8, light: bool) -> bool {
        let mut m = if light {
            settled(None, false)
        } else {
            settled(Some(1.0), true)
        };
        let start = Instant::now();
        let flipped = (1..=40u32).any(|i| {
            let now = start + Duration::from_millis(100) * i;
            m.update_at(&gray(level, 64), now)
        });
        flipped && m.light == light
    }

    #[test]
    fn a_single_frame_cannot_restore_the_glass() {
        // CIQ-323: the page was returned to transparent styling on the first
        // presented frame, so a capture that died again left text over nothing.
        let now = Instant::now();
        let two_seconds = Duration::from_millis(RECOVERY_STABLE_MS);
        assert!(!recovery_complete(1, Some(now), now + two_seconds));
        assert!(!recovery_complete(
            RECOVERY_FRAMES - 1,
            Some(now),
            now + two_seconds
        ));
        // Enough frames, but not enough span yet.
        assert!(!recovery_complete(
            RECOVERY_FRAMES,
            Some(now),
            now + Duration::from_millis(RECOVERY_STABLE_MS - 1)
        ));
        // No start mark at all is not evidence of anything.
        assert!(!recovery_complete(RECOVERY_FRAMES, None, now));
        // Both conditions met.
        assert!(recovery_complete(RECOVERY_FRAMES, Some(now), now + two_seconds));
        assert!(recovery_complete(
            RECOVERY_FRAMES + 100,
            Some(now),
            now + two_seconds
        ));
    }

    #[test]
    fn a_healthy_device_on_the_right_adapter_is_not_rebuilt() {
        // The ordinary refusal: another process holds the output, or the secure
        // desktop does. The device is fine and the adapter is the one that owns
        // this monitor, so a rebuild would only cost the geometry pass and change
        // nothing.
        assert!(!device_is_wrong(None, Some(0x1234), Some(0x1234)));
        assert!(!device_is_wrong(None, None, None));
        // One side unknown is not evidence of a mismatch. Retrying is the cheaper
        // mistake than rebuilding on a guess.
        assert!(!device_is_wrong(None, Some(0x1234), None));
        assert!(!device_is_wrong(None, None, Some(0x1234)));
    }

    #[test]
    fn a_removed_device_is_rebuilt_whatever_the_adapter_says() {
        // A driver reset or update left the device unusable. Retrying against it
        // can never work, which is the whole defect: the panel stayed opaque until
        // the process was restarted.
        assert!(device_is_wrong(Some("DXGI_ERROR_DEVICE_REMOVED"), Some(1), Some(1)));
        assert!(device_is_wrong(Some("DXGI_ERROR_DEVICE_REMOVED"), None, None));
        assert!(device_is_wrong(Some("0x887A0005"), Some(1), Some(2)));
    }

    #[test]
    fn a_panel_that_moved_to_another_gpu_is_rebuilt() {
        // Docked, undocked, or opened on the external monitor the dGPU drives: the
        // device was built on the other adapter and cannot duplicate this output,
        // so `DuplicateOutput` is refused no matter how often it is retried.
        assert!(device_is_wrong(None, Some(0x0000_9C18), Some(0x0000_9C19)));
        // The reverse direction is the same fact, not a different one.
        assert!(device_is_wrong(None, Some(0x0000_9C19), Some(0x0000_9C18)));
    }

    #[test]
    fn a_dead_device_is_not_rebuilt_on_every_retry() {
        // A removed device reports itself removed until a new one exists, so the
        // decision above stays true on every pass. Rebuilding at the retry rate
        // would burn the geometry pass four times a second on a GPU that may be
        // the reason everything is failing.
        let now = Instant::now();
        assert!(rebuild_allowed(None, now), "the first fault of a session recovers at once");
        assert!(!rebuild_allowed(Some(now), now));
        assert!(!rebuild_allowed(
            Some(now),
            now + Duration::from_millis(ENGINE_REBUILD_COOLDOWN_MS - 1)
        ));
        assert!(rebuild_allowed(
            Some(now),
            now + Duration::from_millis(ENGINE_REBUILD_COOLDOWN_MS)
        ));
    }

    #[test]
    fn the_opaque_fallback_is_timed_not_counted() {
        // Counting attempts broke the moment retries began backing off: six
        // attempts is 12.5 s there, which would leave the panel see-through four
        // times longer than the old 3 s.
        let now = Instant::now();
        assert!(fallback_due(3, Some(now), now, false), "three attempts is enough");
        assert!(fallback_due(
            1,
            Some(now),
            now + Duration::from_millis(CAPTURE_FALLBACK_MS),
            false
        ));
        assert!(!fallback_due(
            1,
            Some(now),
            now + Duration::from_millis(CAPTURE_FALLBACK_MS - 1),
            false
        ));
        assert!(!fallback_due(2, Some(now), now + Duration::from_millis(100), false));
        assert!(!fallback_due(0, None, now, false), "an outage that never happened is not due");
        // And the whole point: a backoff of 500+1000+2000 still hands the panel
        // over long before the 12.5 s the sixth attempt would take.
        assert!(CAPTURE_FALLBACK_MS <= 2000);
    }

    #[test]
    fn a_hidden_panel_does_not_latch_opaque_on_a_startup_blip() {
        // Every launch refuses the duplication for about a second while the output
        // settles. Latching at 1.5 s there made the first show arrive opaque and
        // then recover, which is exactly what the owner saw (CIQ-323).
        let now = Instant::now();
        assert!(
            !fallback_due(3, Some(now), now + Duration::from_millis(700), true),
            "three fast retries inside a second are not an outage while hidden"
        );
        assert!(
            !fallback_due(20, Some(now), now + Duration::from_millis(3000), true),
            "the attempt count must not shorten the hidden grace either"
        );
        // Still bounded: a capture that really is gone goes opaque before a show.
        assert!(fallback_due(
            1,
            Some(now),
            now + Duration::from_millis(HIDDEN_CAPTURE_FALLBACK_MS),
            true
        ));
        // A visible panel keeps the short rule, so the see-through window is not
        // widened by any of this.
        assert!(fallback_due(3, Some(now), now, false));
        assert!(fallback_due(
            1,
            Some(now),
            now + Duration::from_millis(CAPTURE_FALLBACK_MS),
            false
        ));
    }

    #[test]
    fn a_hidden_panel_retries_fast_but_not_forever() {
        // The next show must not wait out a backoff, so fresh hidden retries are
        // fast; a long hidden outage still settles back to the backoff.
        let fresh = Duration::from_millis(200);
        let old = Duration::from_millis(HIDDEN_FAST_RETRY_WINDOW_MS);
        for consecutive in 1..=8 {
            assert_eq!(
                capture_retry_delay_ms(consecutive, true, fresh),
                HIDDEN_FAST_RETRY_MS,
                "hidden retry {consecutive} must stay at the fast interval"
            );
        }
        assert_eq!(capture_retry_delay_ms(3, true, old), capture_retry_backoff_ms(3));
        assert_eq!(capture_retry_delay_ms(3, false, fresh), capture_retry_backoff_ms(3));
        assert!(HIDDEN_FAST_RETRY_MS < capture_retry_backoff_ms(3));
    }

    #[test]
    fn capture_retries_back_off_and_are_capped() {
        // One refusal retries promptly; a long storm settles at the cap instead
        // of hammering a locked output twice a second for minutes.
        assert_eq!(capture_retry_backoff_ms(1), 500);
        assert_eq!(capture_retry_backoff_ms(2), 1000);
        assert_eq!(capture_retry_backoff_ms(3), 2000);
        assert_eq!(capture_retry_backoff_ms(4), 4000);
        assert_eq!(capture_retry_backoff_ms(5), 5000);
        assert_eq!(capture_retry_backoff_ms(240), 5000);
        // Monotone, and never shorter than the first attempt.
        let mut prev = 0;
        for n in 1..=40 {
            let ms = capture_retry_backoff_ms(n);
            assert!(ms >= prev && ms >= 500 && ms <= 5000);
            prev = ms;
        }
    }

    #[test]
    fn stats_bounds_and_weighting() {
        assert!(frame_stats(&[]).is_none());
        let black = frame_stats(&bgra(0, 0, 0, 4096)).unwrap();
        assert!(black.p50 < 0.01 && black.p10 < 0.01);
        let white = frame_stats(&bgra(255, 255, 255, 4096)).unwrap();
        assert!(white.p50 > 0.99 && white.p10 > 0.99);
        // BT.709: green reads brighter than an equal-valued blue.
        assert!(
            frame_stats(&bgra(0, 255, 0, 4096)).unwrap().p50
                > frame_stats(&bgra(255, 0, 0, 4096)).unwrap().p50
        );
        // The tint range is monotone and inside the brush's legal range.
        assert!(0.0 < TINT_MIN_ALPHA && TINT_MIN_ALPHA < TINT_MAX_ALPHA && TINT_MAX_ALPHA <= 1.0);
    }

    #[test]
    fn a_half_dark_backdrop_has_a_dark_floor() {
        // The median of a half-dark, half-bright window is mid-grey - the
        // value the old mean collapsed to, where neither palette is
        // readable. Neither percentile answers the real question, though:
        // the palette is scored by its worst tile, and a panel with a black
        // half cannot get dark text on that half.
        let mut half = gray(255, 128);
        half.extend(gray(0, 128));
        let stats = frame_stats(&half).unwrap();
        assert!(stats.p50 > 0.45, "median is the useless middle: {stats:?}");
        assert!(stats.p10 < 0.01, "half the panel is black: {stats:?}");
        let (dark, light) = palette_scores(&stats, PanelMaterial::Lens);
        assert!(
            light <= dark * PALETTE_MARGIN,
            "a half-dark window must not go light: {dark:.2} vs {light:.2}"
        );
    }

    /// The reported bug (CIQ-322): a bright backdrop with one dark strip kept the
    /// dark palette, because the darkest tenth was dark. Scoring by worst tile
    /// makes the bright majority win.
    #[test]
    fn a_bright_backdrop_with_a_dark_strip_goes_light() {
        let frame = bright_with_dark_strip(240, 8, 16, 2);
        let stats = frame_stats(&frame).unwrap();
        assert!(
            stats.p10 < 0.05,
            "the old rule's input is still dark: {stats:?}"
        );
        assert!(stats.p50 > 0.85, "and the panel is bright: {stats:?}");
        let (dark, light) = palette_scores(&stats, PanelMaterial::Lens);
        assert!(
            light > dark * PALETTE_MARGIN,
            "dark text must win on a bright panel: {dark:.2} vs {light:.2}"
        );
        let mut m = Material {
            fresh: true,
            ..settled(Some(0.1), false)
        };
        let now = Instant::now();
        assert!(m.update_at(&frame, now), "a fresh decision may flip");
        assert!(m.light);
    }

    /// Acrylic paints `LIFT + GAIN * a`, so the same backdrop has a different
    /// surface, a different ink ramp and a different palette score. Scoring it
    /// with the lens alpha was the second half of CIQ-322.
    #[test]
    fn the_model_measures_the_material_that_is_drawn() {
        // Bright backdrop: the tint is white and acrylic paints far more of it.
        let lens = settled(Some(0.85), false).surface_luma().unwrap();
        let acrylic = settled_acrylic(Some(0.85), false).surface_luma().unwrap();
        assert!(
            (lens - acrylic).abs() > 0.02,
            "acrylic must not be modelled as the lens: {lens} vs {acrylic}"
        );
        // Acrylic's tint follows the backdrop, so it amplifies rather than
        // opposes: a bright backdrop gets brighter. Modelling it as the lens put
        // the ink ramp on a surface up to ~0.06 darker than the one on screen.
        assert!(acrylic > lens);
        // And that changes the ink the page is told to use, in the band where the
        // two models disagree most.
        let ink_lens = settled(Some(0.65), false).ink();
        let ink_acrylic = settled_acrylic(Some(0.65), false).ink();
        assert_ne!(ink_lens, ink_acrylic, "the ink must follow the drawn material");
        assert!(ink_lens > ink_acrylic, "the lens model over-inks acrylic: {ink_lens} vs {ink_acrylic}");
    }

    #[test]
    fn contrast_ratio_matches_the_wcag_reference_points() {
        // White on black is the textbook 21:1, mid-grey on white is the
        // case the browser's own warning is about.
        assert!((contrast_ratio(1.0, 0.0) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(0.0, 0.0) - 1.0).abs() < 0.01);
        assert!((contrast_ratio(0.929, 0.67) - 2.0).abs() < 0.25);
        // Symmetric, and monotone away from equal luma.
        assert!((contrast_ratio(0.9, 0.2) - contrast_ratio(0.2, 0.9)).abs() < 1e-6);
        assert!(contrast_ratio(0.9, 0.1) > contrast_ratio(0.9, 0.5));
    }

    #[test]
    fn material_follows_the_backdrop() {
        let mut m = settled(None, false);
        let start = Instant::now();
        // A bright scene turns the surface light, exactly once.
        let flipped = feed(&mut m, 255, start, Duration::from_millis(50), 60);
        assert!(flipped.is_some(), "a bright backdrop must go light");
        assert!(m.light);
        // Feeding it the same scene again does not flip it back and forth.
        assert!(feed(&mut m, 255, flipped.unwrap(), Duration::from_millis(50), 40).is_none());
        assert!(m.light);
        // A dark scene takes it back, also exactly once.
        let back = feed(&mut m, 0, flipped.unwrap(), Duration::from_millis(50), 80);
        assert!(back.is_some(), "a dark backdrop must go back to dark text");
        assert!(!m.light);
    }

    #[test]
    fn geometry_cache_keeps_the_two_hottest_boxes() {
        // A show cycle is bar box, then settled box. Both must survive it:
        // regenerating either is ~40ms of work the reveal waits on.
        let mut cache: GeometryCache<u32> = GeometryCache::new();
        cache.put((700, 60, 1), 1);
        cache.put((700, 441, 1), 2);
        assert_eq!(cache.get((700, 60, 1)), Some(1));
        assert_eq!(cache.get((700, 441, 1)), Some(2));
        // A third box evicts the coldest; the settled box lives on.
        cache.put((700, 300, 1), 3);
        assert_eq!(cache.get((700, 60, 1)), None, "coldest box is evicted");
        assert_eq!(cache.get((700, 441, 1)), Some(2), "settled box survives a hide");
        assert_eq!(cache.get((700, 300, 1)), Some(3));
        assert_eq!(cache.entries.len(), GEOMETRY_CACHE_DEPTH);
        // Identity includes scale: a DPI change must never reuse pixels.
        assert_eq!(cache.get((700, 300, 2)), None);
        // Re-inserting a box replaces it rather than deepening the cache.
        cache.put((700, 300, 1), 4);
        assert_eq!(cache.get((700, 300, 1)), Some(4));
        assert_eq!(cache.entries.len(), GEOMETRY_CACHE_DEPTH);
    }

    #[test]
    fn spring_overshoots_slightly_then_settles_independent_of_frame_rate() {
        // Leaves most of the way open, then overshoots and settles.
        assert_eq!(swell_bend(0.0), SWELL_START);
        let peak = (0..420).map(|ms| swell_bend(ms as f32)).fold(0.0_f32, f32::max);
        // Overshoot is proportional to the distance left to travel: with the
        // spring leaving from SWELL_START it is a hair, never a bounce.
        assert!(peak > 1.001 && peak < 1.06, "overshoot out of band: {peak}");
        assert_eq!(swell_bend(SWELL_MS), 1.0);
        assert_eq!(swell_bend(SWELL_MS * 5.0), 1.0);
        let mut a = super::Spring { value: 0.0, velocity: 0.0 };
        let mut b = a;
        a.step(1.0, 0.1);
        for _ in 0..10 { b.step(1.0, 0.01); }
        assert!((a.value - b.value).abs() < 0.0001);
        assert!((a.velocity - b.velocity).abs() < 0.001);
        for _ in 0..100 { b.step(0.88, 0.016); }
        assert_eq!(b.value, 0.88);
        for _ in 0..100 { b.step(1.0, 0.016); }
        assert_eq!(b.value, 1.0);
    }

    #[test]
    fn continuous_corner_points_match_lens_boundary() {
        for (x, y) in super::corner_offsets() {
            let (depth, nx, ny) = super::lens_profile(x, y, 160.0, 96.0, super::CORNER_RADIUS);
            assert!(depth.abs() < 0.001, "corner mismatch: {x},{y} -> {depth}");
            assert!(nx.is_finite() && ny.is_finite());
            assert!((nx.hypot(ny) - 1.0).abs() < 0.0001);
        }
        let (d1, _, _) = super::lens_profile(8.0, 0.0, 160.0, 96.0, 8.0);
        let (d2, _, _) = super::lens_profile(16.0, 0.0, 320.0, 192.0, 16.0);
        // At twice the size the depth is twice as large, not the same number.
        // (Exact equality held while the corner was a circular arc by luck of
        // where the subtraction cancelled; it is a coincidence, not a rule.)
        assert!((d1 * 2.0 - d2).abs() < 1e-4, "{d1} vs {d2}");
        assert!(super::lens_clip_css().starts_with("polygon("));
    }

    #[test]
    fn rounded_mask_is_transparent_outside_and_opaque_inside() {
        let (w, h) = (40u32, 24u32);
        let mask = super::rounded_mask(w, h, 1.0, 8.0);
        let alpha = |x: u32, y: u32| mask[((y * w + x) * 4 + 3) as usize];
        assert_eq!(alpha(w / 2, h / 2), 255, "centre must be opaque");
        assert_eq!(alpha(0, 0), 0, "corner must be transparent");
        assert_eq!(alpha(w - 1, h - 1), 0, "corner must be transparent");
        assert_eq!(alpha(w / 2, 0), 255, "straight edge must stay opaque");
        assert_eq!(alpha(0, h / 2), 255, "straight edge must stay opaque");
    }

    #[test]
    fn the_rim_bends_hard_and_the_band_ends_at_its_width() {
        let (w, h) = (480usize, 320usize);
        let map = super::bezel_bytes(w, h);
        let red = |x: usize, y: usize| map[(y * w + x) * 4 + 2] as i32;
        let mid = h / 2;
        // 4 px in, the rim already reads tens of px of backdrop; at the band's
        // own width the read is gone and the middle is neutral.
        let rim = red(4, mid);
        let band_end = red(super::BEZEL_MARGIN as usize, mid);
        let centre = red(w / 2, mid);
        if super::SAMPLE_OUTWARD {
            assert!(rim < 40, "rim {rim} must bend hard");
        } else {
            assert!(rim > 150, "rim {rim} must pull hard");
        }
        assert_eq!(
            band_end, 128,
            "the band must end at {} px, got {band_end}",
            super::BEZEL_MARGIN
        );
        assert_eq!(centre, 128, "center must stay neutral, got {centre}");
    }

    /// A short panel must not carry a band past its own middle. The dock is
    /// 760x60: with the uncapped 56 px band the bend was still 30 px deep at
    /// the mid row, where `lens_profile`'s normal flips sign, so the backdrop
    /// read as sliced horizontally in half.
    #[test]
    fn the_rim_band_never_reaches_the_middle_of_a_short_panel() {
        let (w, h) = (760usize, 60usize);
        let band = super::bezel_band(h as f32);
        assert!(band < h as f32 * 0.5, "band {band} still overlaps the middle");
        let map = super::bezel_bytes(w, h);
        let red = |x: usize, y: usize| map[(y * w + x) * 4 + 2] as i32;
        let green = |x: usize, y: usize| map[(y * w + x) * 4 + 1] as i32;
        // The rim still bends at the top edge and on the left edge.
        assert!((green(w / 2, 2) - 128).abs() > 10, "top rim lost its bend");
        assert!((red(1, h / 2) - 128).abs() > 10, "side rim lost its bend");
        // Nothing moves across the middle: the two halves agree.
        for y in [h / 2 - 1, h / 2, h / 2 + 1] {
            assert_eq!(green(w / 2, y), 128, "vertical shift at mid row {y}");
        }
        // A tall pane keeps the full band.
        assert_eq!(super::bezel_band(417.0), super::BEZEL_MARGIN);
        // The corner reaches less far so the band can turn an 8 px radius
        // without bunching on the diagonal; along a straight side it is
        // untouched. It scales the shift, so the corner's bend still ends at
        // the band's end rather than in half the distance.
        assert_eq!(super::corner_taper(1.0, 0.0), 1.0);
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let diagonal = super::corner_taper(s, s);
        assert!(diagonal > 0.5 && diagonal < 0.7, "diagonal taper {diagonal}");
    }

    #[test]
    fn the_rim_read_never_folds_over_itself() {
        // A read position that goes out and comes back shows the same backdrop
        // twice - that is the mirror the rim had. Both reads are monotone by
        // construction: the read only ever moves one way with depth.
        for (w, h) in [(760usize, 60usize), (760, 520)] {
            let map = super::bezel_bytes(w, h);
            let band = super::bezel_band(w.min(h) as f32);
            let range = super::lens_range(w as u32, h as u32, 1.0);
            assert_eq!(range, band, "the map's range must be the band it bends");
            let y = h / 2;
            let read = |x: usize| {
                let red = map[(y * w + x) * 4 + 2] as f32;
                x as f32 + (red - 128.0) / 127.0 * range
            };
            // Where the outer edge reads from: outside the pane for the outward
            // model, from inside it for the inward one.
            let first = read(0);
            if super::SAMPLE_OUTWARD {
                assert!(first < 0.0, "the edge must read outside the pane, got {first}");
            } else {
                assert!(first > 0.0 && first < band, "the edge must read inside the band, got {first}");
            }
            // The shift must also change smoothly: a cap that clamps leaves a
            // flat 1:1 strip at the border and then jumps the stretch to ~6x,
            // which reads as a hard line parallel to the edge.
            let mut previous = f32::NEG_INFINITY;
            let mut previous_stretch: Option<f32> = None;
            for x in 0..(band as usize * 2) {
                let s = read(x);
                // One 8-bit level is ~0.2 px, so a real fold (several px per
                // column) cannot hide behind the tolerance.
                assert!(s >= previous - 0.5, "fold at x = {x}: {previous} -> {s}");
                if x > 0 {
                    let stretch = s - previous;
                    assert!(stretch < 5.0, "stretch {stretch}x at x = {x} is a cliff");
                    if let Some(last) = previous_stretch {
                        assert!(
                            (stretch - last).abs() < 1.5,
                            "stretch jumps {last} -> {stretch} at x = {x}"
                        );
                    }
                    previous_stretch = Some(stretch);
                }
                previous = s;
            }
            // Precision in use: the edge cell carries `RIM_PULL` of the range,
            // which is the pull's own share and no longer half of it.
            let edge = map[(y * w) * 4 + 2];
            assert!((edge as i32 - 128).abs() > 30, "edge cell only reaches {edge} of the range");
        }
    }

    /// The band's depth comes from the true 8 px outline, its direction from a
    /// box rounder than that outline. With the outline's own normal the
    /// direction snaps to the nearest edge a few px inside a corner, which
    /// folds a band this wide into a fan.
    #[test]
    fn the_rim_direction_comes_from_a_rounder_box_than_its_depth() {
        // A box large enough that neither corner is clamped by the panel's own
        // half size, and a point just inside the true corner but well within
        // the rounder box's: the true outline's normal has already snapped to
        // an axis there, while the rounder box is still turning.
        // A small outline radius on a large box, so the point can be clear of
        // the true corner (axis-aligned normal) while still deep inside the
        // rounder box's corner (a turning one). The radius is stated here
        // rather than taken from the panel's, because what is under test is the
        // split between depth and direction, not the shipped corner size.
        let (w, h) = (400.0, 400.0);
        let r = 8.0;
        let r_dir = super::BEZEL_MARGIN.max(r);
        let (x, y) = (40.0, 40.0);
        let (depth, tx, ty) = super::lens_profile(x, y, w, h, r);
        assert!(depth > 10.0, "the point must be inside the pane, got {depth}");
        assert!(tx == 0.0 || ty == 0.0, "the outline's own normal is axis aligned: {tx},{ty}");
        let (_, dx, dy) = super::lens_profile(x, y, w, h, r_dir);
        assert!(dx.abs() > 0.3 && dy.abs() > 0.3, "the rounder box still turns: {dx},{dy}");
    }

    #[test]
    fn the_rim_profile_is_vertical_at_the_edge_and_bends_like_glass() {
        // A parabola (the old (1-t)^2 rim) leaves the edge almost flat; a
        // squircle stands up at t = 0, which is what puts the bend at the rim.
        assert!(super::height_profile(0.01) > 0.44, "edge is not vertical");
        assert!((super::height_profile(1.0) - 1.0).abs() < 1e-6);
        let band = super::BEZEL_MARGIN;
        let thickness = band * super::RIM_THICKNESS;
        let mut previous = super::rim_shift(0.0, band, thickness);
        assert!(previous > 55.0, "the rim must read tens of px in, got {previous}");
        for step in 1..=100 {
            let current = super::rim_shift(step as f32 / 100.0, band, thickness);
            assert!(current <= previous + 0.5, "the shift must fall inward");
            previous = current;
        }
        assert_eq!(super::rim_shift(1.0, band, thickness), 0.0);
    }

    /// Contact shadow stays clear under the panel and fades outward, so it
    /// reads as a pane sitting on the desktop instead of a dark frame.
    #[test]
    fn shadow_is_clear_under_the_panel_and_fades_outward() {
        let (pw, ph, margin) = (200usize, 120usize, super::SHADOW_MARGIN as usize);
        let (w, h) = (pw + margin * 2, ph + margin * 2);
        let bytes = super::shadow_bytes(w, h, pw, ph, margin, 1.0, super::CORNER_RADIUS);
        let alpha = |x: usize, y: usize| bytes[(y * w + x) * 4 + 3];
        assert_eq!(alpha(margin + pw / 2, margin + ph / 2), 0, "panel interior darkened");
        let near = alpha(margin + pw / 2, margin + ph + 2);
        assert!(near > 0, "no shadow under the panel");
        assert_eq!(alpha(margin + pw / 2, h - 1), 0, "shadow never reaches zero");
        let far = alpha(margin + pw / 2, margin + ph + 18);
        assert!(near > far, "shadow must fade outward: {near} vs {far}");
        // Symmetric: a pane sitting flat casts the same on all four sides.
        let (mx, my) = (margin + pw / 2, margin + ph / 2);
        assert_eq!(alpha(mx - pw / 2 - 2, my), alpha(mx + pw / 2 + 1, my), "left/right differ");
        assert_eq!(alpha(mx, my - ph / 2 - 2), alpha(mx, my + ph / 2 + 1), "top/bottom differ");
        // The old curve clipped at its blur radius and left a faint ring
        // there; a Gaussian is monotonic all the way out, so nothing may rise.
        let below = |d: usize| alpha(margin + pw / 2, margin + ph + d);
        let profile: Vec<u8> = (0..margin).map(below).collect();
        assert!(
            profile.windows(2).all(|w| w[0] >= w[1]),
            "shadow must not rise on its way out: {profile:?}"
        );
        // Reduced on purpose: felt at the edge, not seen as a band. The old
        // single 0.30 lobe peaked at 77; the two lobes peak at 55.
        assert!(profile[0] <= 60, "shadow still too strong: {}", profile[0]);
        assert!(profile[4] < profile[0], "no falloff inside the contact band");
    }

    #[test]
    fn local_tint_is_bounded_and_preserves_backdrop_hue() {
        let grid = super::backdrop_grid(&bgra(30, 60, 180, 64 * 64), 64, 64, (0.4, 0.4, 0.4, 0.2));
        for c in grid {
            assert!(c[0] > c[1] && c[1] > c[2]);
            assert!(c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            assert!(c[3] < 0.09);
        }
        let mut split = gray(0, 64 * 64);
        for y in 0..64 { for x in 32..64 { split[(y * 64 + x) * 4..(y * 64 + x) * 4 + 3].fill(255); } }
        let grid = super::backdrop_grid(&split, 64, 64, (0.05, 0.05, 0.05, 0.2));
        assert!(grid[3][3] > grid[0][3], "bright region needs stronger dark scrim");
    }

    #[test]
    fn the_rim_shows_the_world_outside_the_pane() {
        // The rim is an image of the surroundings, not a highlight: the band
        // has to sample the desktop *around* the panel while its middle passes
        // the backdrop straight through.
        let (w, h) = (160usize, 96usize);
        let map = super::reflect_bytes(w, h, 1.0, super::CORNER_RADIUS);
        let at = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            (map[i + 2] as i32 - 128, map[i + 1] as i32 - 128)
        };
        let (tx, ty) = at(w / 2, 0);
        assert!(ty < -100, "the top rim must read above the pane: {ty}");
        assert!(tx.abs() < 20, "and straight out, not sideways: {tx}");
        let (bx, by) = at(w / 2, h - 1);
        assert!(by > 100, "the bottom rim must read below the pane: {by}");
        let (lx, _) = at(0, h / 2);
        assert!(lx < -100, "the left rim must read beside the pane: {lx}");
        assert_eq!(at(w / 2, h / 2), (0, 0), "the middle must transmit unchanged");
        // The read lives in the outer share of the band and falls as a fourth
        // power, so the rim is a few px of bent desktop rather than a haze
        // spread over 33-56 px. At 12 px in it must already be gone.
        let (_, near_edge) = at(w / 2, 0);
        let (_, deeper) = at(w / 2, 12);
        assert!(deeper > near_edge, "the read must relax with depth");
        assert!(
            deeper.abs() * 10 < near_edge.abs(),
            "the reflected read must fade out within the rim: {deeper} at 12 px"
        );

        // Its weight is the Fresnel term: strongest on the border, gone before
        // the band's inner end, so nothing of it lands on the text.
        let mask = super::reflection_mask_bytes_for(w, h, 1.0);
        let alpha = |x: usize, y: usize| mask[(y * w + x) * 4 + 3];
        assert!(alpha(w / 2, 0) > 180, "the border is the strongest reflection");
        let mut previous = alpha(w / 2, 0);
        for y in 1..20 {
            let current = alpha(w / 2, y);
            assert!(current <= previous, "the reflection must fade inward");
            previous = current;
        }
        assert_eq!(alpha(w / 2, h / 2), 0, "no reflection over the text");

        // Diagonal of a circular corner removes 0.293R, not the 0.159R a
        // sqrt-cos profile did (which read as square); the squircle keeps that
        // bite with continuous curvature.
        let mid = super::corner_offsets();
        let (dx, dy) = mid[mid.len() / 2];
        let expected = super::CORNER_RADIUS * (1.0 - std::f32::consts::FRAC_1_SQRT_2);
        assert!(
            (dx - expected).abs() < 0.01 && (dy - expected).abs() < 0.01,
            "corner is not the continuous curve it claims: {dx},{dy}"
        );
    }

    #[test]
    fn the_inward_pull_never_folds_the_band() {
        if super::SAMPLE_OUTWARD {
            return;
        }
        // Where each depth of the band reads from. It has to only ever move
        // further in: a depth that reads shallower than the one before it is a
        // fold, and a fold shows the pane's middle twice - the mirror.
        for band in [21.0_f32, 42.0, super::BEZEL_MARGIN] {
            let mut previous = -1.0_f32;
            for step in 0..=(band as i32) {
                let t = step as f32 / band;
                let read =
                    step as f32 + super::RIM_PULL * band * (1.0 - t).powi(super::RIM_FALLOFF);
                assert!(read >= previous, "pull folds in the {band} px band at {step}: {read} < {previous}");
                // Never reads past the band, so it stays under the pane and
                // meets the 1:1 middle exactly at the band's end.
                assert!(read <= band + 1e-3, "pull reads {read} px into a {band} px band");
                previous = read;
            }
            assert_eq!(previous, band);
        }
    }

    #[test]
    fn the_middle_zoom_is_a_constant_and_not_in_the_map() {
        // The zoom is a source-space scale, so every frame carries the same
        // one. The map must not carry it: the show swell scales the map, and a
        // zoom inside it would animate on every open.
        let span = 1.0 - 2.0 * super::zoom_inset();
        assert!(
            (span - 1.0 / super::MIDDLE_ZOOM).abs() < 1e-6,
            "the zoom reads {span} of the crop"
        );
        assert!(span < 1.0, "the zoom must magnify, not shrink");
        let (w, h) = (480usize, 320);
        let map = super::bezel_bytes(w, h);
        let red = |x: usize, y: usize| map[(y * w + x) * 4 + 2] as i32;
        let band = super::BEZEL_MARGIN as usize;
        for x in (band + 4)..=(w - band - 4) {
            assert_eq!(red(x, h / 2), 128, "the map carries a zoom at {x}");
        }
    }

    #[test]
    fn the_rim_carries_its_read_around_the_border() {
        // A radial pull on its own lays the backdrop down as a column
        // stretched outward; the slide along the edge is what makes the band
        // read as a sweep of the surroundings, like a bubble wrapping what is
        // beside it. It fans away from each edge's midpoint, so the top edge's
        // left half and right half travel opposite ways and their corners
        // gather both. A single tangent direction spun instead.
        let (w, h) = (480usize, 320);
        let map = super::bezel_bytes(w, h);
        let at = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            (map[i + 2] as i32, map[i + 1] as i32) // (red, green) = (x, y) shift
        };
        // Left edge, quarter way down: slides up toward the top-left corner.
        let (_, up) = at(1, h / 4);
        assert!(up < 116, "left edge does not fan toward its corner: {up}");
        // Mirrored point on the same edge slides down by the same amount.
        let (_, down) = at(1, h - 1 - h / 4);
        assert!((128 - up) == (down - 128), "left edge is not symmetric: {up} {down}");
        // Mid-edge: no slide, and the radial read is still strong.
        let (left, mid) = at(1, h / 2);
        assert!((left - 128).abs() > 32, "left edge lost its radial read: {left}");
        assert_eq!(mid, 128, "mid-edge still slides along the border: {mid}");
        // Top edge mirrors the same behaviour on the other axis.
        let (up_left, _) = at(w / 4, 1);
        let (up_right, _) = at(w - 1 - w / 4, 1);
        assert!((128 - up_left) == (up_right - 128), "top edge is not symmetric: {up_left} {up_right}");
        assert!(up_left < 128 && up_right > 128, "top edge does not fan: {up_left} {up_right}");
        // It is gone by the band's end, where the pane is a plain window.
        let band = super::bezel_band(w.min(h) as f32) as usize;
        assert_eq!(at(band + 4, h / 2), (128, 128), "slide leaks past the band");
    }

    /// Luminance of the glass: the wash composited over the backdrop.
    fn composite(wash: (f32, f32, f32, f32), luma: f32) -> f32 {
        let tint = 0.2126 * wash.0 + 0.7152 * wash.1 + 0.0722 * wash.2;
        wash.3 * tint + (1.0 - wash.3) * luma
    }

    #[test]
    fn wash_stays_in_band_and_crosses_the_switch_smoothly() {
        let at = |luma: f32| settled(Some(luma), false)
        .wash();
        for luma in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let a = at(luma).3;
            assert!(
                (TINT_MIN_ALPHA..=TINT_MAX_ALPHA).contains(&a),
                "alpha {a} out of band at {luma}"
            );
        }
        // The palette flips at the switch: the glass itself must not.
        let lo = MATERIAL_SWITCH - 0.001;
        let hi = MATERIAL_SWITCH + 0.001;
        let jump = (composite(at(hi), hi) - composite(at(lo), lo)).abs();
        assert!(jump < 0.01, "wetness jumped {jump} across the switch");
    }

    #[test]
    fn dwell_swallows_transient_backdrops() {
        // A scene cut makes the panel want the other palette on the first frame;
        // the dwell is what stops that from being a flip.
        let mut m = settled(Some(0.50), false);
        let now = Instant::now();
        let step = Duration::from_millis(50);
        assert!(!m.update_at(&gray(255, 64), now), "one frame cannot flip it");
        assert!(!m.update_at(&gray(255, 64), now + step));
        assert!(m.pending.is_some(), "a crossing frame starts the dwell");
        assert!(!m.update_at(&gray(0, 64), now + step * 2));
        assert!(
            m.pending.is_none(),
            "a frame back under the band abandons it"
        );
        assert!(!m.light);
    }

    #[test]
    fn a_fresh_show_decides_on_its_first_frame() {
        // Panel was open over a dark backdrop, reopens over a bright one:
        // the first frame must flip the palette, not the eighth. Frames
        // only arrive when the desktop changes, so waiting to settle
        // would leave the page palette seconds behind the glass.
        let now = Instant::now();
        let mut m = Material { fresh: true, ..settled(Some(0.1), false) };
        assert!(m.update_at(&gray(255, 64), now));
        assert!(m.light);
        // Settling is back on for the frames after the open.
        let mut m = settled(Some(0.54), false);
        assert!(
            !m.update_at(&gray(255, 64), now),
            "dwell must still gate later flips"
        );
        assert!(!m.light);
    }

    /// Raw backdrop level whose composited glass surface lands on
    /// `target`. The palette decision reads the surface, so tests must
    /// aim at that, not at a raw gray.
    fn raw_for_surface(target: f32) -> u8 {
        let surface = |v: u8| {
            settled(Some(v as f32 / 255.0), false)
            .surface_luma()
            .unwrap()
        };
        (0..=255u8)
            .min_by(|&a, &b| {
                (surface(a) - target)
                    .abs()
                    .partial_cmp(&(surface(b) - target).abs())
                    .unwrap()
            })
            .unwrap()
    }

    #[test]
    fn surface_luma_composites_the_wash() {
        let surface = |luma: f32| {
            settled(Some(luma), false)
            .surface_luma()
            .unwrap()
        };
        assert!(surface(0.0) > 0.0 && surface(0.0) < 0.05, "dark wash still lifts black slightly");
        assert!(surface(1.0) > 0.99);
        // The wash pulls the middle toward its own tint, so the surface
        // is not the raw luma.
        assert!((surface(0.5) - 0.48).abs() < 0.02);
        assert_eq!(
            settled(None, false).surface_luma(),
            None
        );
    }

    #[test]
    fn ink_peaks_at_the_balance_and_fades_out() {
        assert_eq!(ink_ramp(0.0), 0);
        assert_eq!(ink_ramp(1.0), 0);
        assert_eq!(ink_ramp(PALETTE_BALANCE), 100);
        assert_eq!(ink_ramp(PALETTE_BALANCE - INK_SPAN), 0);
        assert_eq!(ink_ramp(PALETTE_BALANCE + INK_SPAN), 0);
        // Quantized to 5% steps, monotone on each side of the peak.
        let mut prev = 0;
        for i in 0..=20 {
            let ink = ink_ramp(PALETTE_BALANCE - INK_SPAN + INK_SPAN * i as f32 / 20.0);
            assert!(ink >= prev && ink <= 100);
            assert_eq!(ink % 5, 0);
            prev = ink;
        }
        assert_eq!(prev, 100);
        let mut prev = 100;
        for i in 0..=20 {
            let ink = ink_ramp(PALETTE_BALANCE + INK_SPAN * i as f32 / 20.0);
            assert!(ink <= prev);
            prev = ink;
        }
        assert_eq!(prev, 0);
        // No sample yet: no ink, so the page keeps the base palette.
        assert_eq!(
            settled(None, false).ink(),
            0
        );
    }

    #[test]
    fn the_band_between_the_palettes_holds_either_one() {
        // Backdrops in the middle score both palettes within the margin, so the
        // palette must not move in either direction however long it rests there.
        // That is the hysteresis the old LIGHT_PANEL_MIN/EXIT pair provided, and
        // the margin has to be relative or the band is a knife edge.
        for level in [0.46f32, 0.48, 0.49] {
            let inside = (level * 255.0).round() as u8;
            assert!(!reaches(inside, true), "{level} must not go light");
            assert!(!reaches(inside, false), "{level} must not go dark");
        }
        // And the two ends still move: the band is a rest, not a dead zone.
        assert!(reaches(255, true), "a bright end must go light");
        assert!(reaches(0, false), "a dark end must go dark");
        // The score crossover is where the ink ramp says contrast is balanced.
        assert!(PALETTE_MARGIN > 1.0);
    }

    #[test]
    fn the_palette_waits_out_the_dwell_and_the_cooldown() {
        let mut m = settled(None, false);
        let start = Instant::now();
        // The first frames past the threshold only start the dwell: a
        // scene cut cannot reach the palette inside PALETTE_DWELL.
        let step = Duration::from_millis(50);
        let early = start + PALETTE_DWELL - step;
        assert!(feed(&mut m, 255, start, step, 3).is_none());
        assert!(!m.light);
        assert!(m.pending.is_some());
        // Once the dwell has run the palette flips.
        assert!(feed(&mut m, 255, early, step, 4).is_some());
        assert!(m.light);
        // The cooldown then refuses the way back even with the dwell met.
        let back = feed(&mut m, 0, start, step, 8);
        assert!(back.is_none(), "the cooldown gates the way back");
        assert!(m.light);
        // After it has run out the way back is allowed.
        let after = start + PALETTE_COOLDOWN;
        assert!(feed(&mut m, 0, after, step, 80).is_some());
        assert!(!m.light);
    }

    #[test]
    fn a_show_arms_one_held_represent() {
        // A flip swapchain paints nothing until the next Present, so a
        // show arms one held re-present. Exactly one: a refresh that is
        // never consumed re-presents the mirror every pass.
        let mut c = ShowCycle { refresh: false, swell: None };
        assert!(!c.take_refresh(), "nothing armed before a show");
        c.arm();
        assert!(c.take_refresh(), "the reveal needs the held frame");
        assert!(!c.take_refresh(), "one present per show, not a loop");
        c.arm();
        assert!(c.take_refresh(), "the next show arms it again");
    }

    #[test]
    fn the_swell_waits_for_the_reveal_and_ends_exactly_once() {
        // The swell drives the lens from nearly open to full on a static
        // desktop. It must end: a swell that stays armed re-presents forever.
        // A show arms only the held re-present; the settle waits for the
        // reveal, otherwise it runs while the page is still painting and the
        // user sees its tail.
        let mut c = ShowCycle { refresh: false, swell: None };
        assert_eq!(c.bend(), (1.0, false), "no show means no swell");
        c.arm();
        assert!(!c.swelling(), "arming a show does not start the settle");
        c.arm_swell();
        assert!(c.swelling());
        let (start, running) = c.bend_at(0.0);
        // Opens most of the way on the first frame: the panel is already on
        // screen when this runs, so a flat start reads as a late bend.
        assert_eq!(start, SWELL_START);
        assert!(start > 0.8, "the edge bend must be there on the reveal frame");
        assert!(running, "still running at its start");
        let (end, running) = c.bend_at(SWELL_MS);
        assert_eq!(end, 1.0);
        assert!(!running, "a full bend ends the swell");
        assert!(!c.swelling(), "and it must not stay armed");
        // A pass after the swell reads full, and cannot restart it.
        assert_eq!(c.bend_at(SWELL_MS * 3.0), (1.0, false));
        assert_eq!(c.bend(), (1.0, false));
    }

    #[test]
    fn hidden_passes_poll_the_backdrop_on_an_interval() {
        // Hidden: the material must still track the backdrop, because the
        // host pushes the show state (palette included) before it reveals
        // the panel — but not at full rate, and never a present.
        assert_eq!(pass_plan(true, false, 0), Pass::Frame, "panel is up");
        assert_eq!(
            pass_plan(false, true, 0),
            Pass::Frame,
            "the startup prewarm still owes a present"
        );
        assert_eq!(pass_plan(false, false, 0), Pass::Wait, "just polled");
        assert_eq!(pass_plan(false, false, HIDDEN_POLL_MS - 1), Pass::Wait);
        assert_eq!(pass_plan(false, false, HIDDEN_POLL_MS), Pass::Poll);
    }

    #[test]
    fn swell_passes_are_frame_paced() {
        // Swell passes re-present the held mirror; a stalled desktop must
        // not spin the loop faster than a captured frame would.
        let cap = display_frame_cap_ms(60);
        assert!(!swell_pass_due(0, cap));
        assert!(!swell_pass_due(cap - 1, cap));
        assert!(swell_pass_due(cap, cap));
    }

    #[test]
    fn the_present_cap_follows_the_display_rate() {
        // A 60 Hz display keeps the old 16 ms cap; a 144/165 Hz panel must
        // not be throttled to 60. Unknown or absurd rates fall back to 16.
        assert_eq!(display_frame_cap_ms(0), 16, "unknown refresh keeps 60 Hz");
        assert_eq!(display_frame_cap_ms(60), 16);
        assert_eq!(display_frame_cap_ms(75), 13);
        assert_eq!(display_frame_cap_ms(120), 8);
        assert_eq!(display_frame_cap_ms(144), 6);
        assert_eq!(display_frame_cap_ms(165), 6);
        assert_eq!(display_frame_cap_ms(240), 4, "clamped so the loop cannot spin");
    }

    #[test]
    fn moving_content_is_decided_by_frame_age_not_by_the_last_pass() {
        // The desktop hands over a frame every 16-33ms while this loop
        // turns over every 2-5ms, so most passes acquire nothing. Reading
        // "did the last pass get a frame" therefore says the desktop is
        // still while video plays, the swell re-presents the frozen
        // mirror, and the backdrop sits still for SWELL_MS.
        assert!(desktop_recent(Some(0)));
        assert!(desktop_recent(Some(MIN_FRAME_MS as u64)));
        assert!(desktop_recent(Some(DESKTOP_RECENT_MS - 1)));
        assert!(!desktop_recent(Some(DESKTOP_RECENT_MS)));
        assert!(!desktop_recent(Some(1000)));
        // Never saw a frame (startup, dead session): not moving.
        assert!(!desktop_recent(None));
    }

    #[test]
    fn the_glass_region_keeps_the_shadow_and_drops_the_rest() {
        // The window is max-panel sized; the region must be the panel plus
        // the shadow margin on every side, or the contact shadow is cut off
        // at the window edge.
        assert_eq!(glass_region_size(700, 60), (700 + 88, 60 + 88));
        // And it must actually save composition area on a collapsed panel.
        assert!(glass_region_size(700, 60).1 < glass_region_size(700, 600).1);
    }

    #[test]
    fn a_show_waits_only_on_a_desktop_that_can_answer() {
        // Still desktop: the hidden poll already holds its frame, so any
        // wait is pure latency on the reveal.
        assert_eq!(refresh_wait_ms(false), 0);
        // Animating: bounded by one 120 Hz frame, never a full poll.
        assert_eq!(refresh_wait_ms(true), SHOW_REFRESH_WAIT_MS);
        assert!(SHOW_REFRESH_WAIT_MS < MIN_FRAME_MS as u32);
    }

    #[test]
    fn a_swell_does_not_re_present_the_mirror_over_moving_content() {
        // Static desktop: no captured frame exists to paint the swell, so
        // the mirror does. Moving desktop: the captures paint it, and a
        // mirror re-present would drop every one of them (it resets the
        // same frame gate) and freeze the backdrop for the whole swell.
        assert!(
            swell_wants_mirror(true, false),
            "a static desktop needs the mirror to animate"
        );
        assert!(
            !swell_wants_mirror(true, true),
            "wrong choice here freezes a playing backdrop for SWELL_MS"
        );
        assert!(!swell_wants_mirror(false, false));
        assert!(!swell_wants_mirror(false, true));
    }

    #[test]
    fn crop_box_clamps_to_the_frame() {
        let frame = (1920u32, 1080u32);
        // Inside the frame: exactly the box the panel asked for.
        assert_eq!(
            clamp_panel_box(100, 200, 700, 441, 0, 0, frame.0, frame.1),
            (100, 200, 700, 441)
        );
        // Offset output origin subtracts (monitor not at 0,0).
        assert_eq!(
            clamp_panel_box(100, 200, 700, 441, 100, 200, frame.0, frame.1),
            (0, 0, 700, 441)
        );
        // Flush to the left/top edge: clamped origin, shorter box — the
        // caller treats a short box as "no exact crop" and holds the last
        // frame instead of showing a half-cropped one.
        assert_eq!(
            clamp_panel_box(-8, -8, 700, 441, 0, 0, frame.0, frame.1),
            (0, 0, 692, 433)
        );
        // Same on the far side.
        assert_eq!(
            clamp_panel_box(1800, 1000, 700, 441, 0, 0, frame.0, frame.1),
            (1800, 1000, 120, 80)
        );
        // Fully off the output: zero area, never a panic or a wrap.
        assert_eq!(
            clamp_panel_box(4000, 4000, 700, 441, 0, 0, frame.0, frame.1),
            (1920, 1080, 0, 0)
        );
    }

    #[test]
    fn glass_fallback_latch_clears_on_recovery() {
        assert!(!super::glass_failed());
        super::mark_glass_failed();
        assert!(super::glass_failed());
        // The first recovery is the one the host has to hear about.
        assert!(super::mark_glass_ok());
        assert!(!super::glass_failed());
        assert!(!super::mark_glass_ok());
    }

    /// Probe: draw the production material over a *real* desktop frame and
    /// dump it. This is the only way to see the glass — the live window is
    /// excluded from capture.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn probe_dump_material_over_desktop() {
        use super::*;
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
        let (pw, ph) = (760u32, 417u32);
        let (bw, bh) = (pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2);
        let window = GlassWindow::create(0, bw, bh).expect("cloaked probe window");
        let mut engine = Engine::build_for_test(window.hwnd(), bw, bh, pw, ph).expect("engine");
        // Real desktop behind the panel: a monotone source would hide a slice.
        let monitor = unsafe {
            MonitorFromWindow(
                window.hwnd(),
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let mut cap = Capture::start(&engine.device, monitor).expect("desktop duplication");
        let ok = refresh_mirror(&mut cap, &engine.context, 500);
        eprintln!("mirror refreshed: {ok}");
        let pad = BLUR_PAD as i32;
        let want_x = (cap.frame_w as i32 - pw as i32) / 2 - pad;
        let want_y = (cap.frame_h as i32 - ph as i32) / 2 - pad;
        let (bx, by, cw, ch) = clamp_panel_box(
            want_x,
            want_y,
            pw + BLUR_PAD * 2,
            ph + BLUR_PAD * 2,
            0,
            0,
            cap.frame_w,
            cap.frame_h,
        );
        let dx = clamp_offset(bx, want_x);
        let dy = clamp_offset(by, want_y);
        engine
            .copy_crop(&cap.mirror, bx, by, cw, ch, dx, dy)
            .expect("crop");
        let sample = engine.sample_backdrop().expect("sample");
        let mut material = Material { fresh: true, ..settled(None, true) };
        material.update(&sample);
        engine
            .update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)
            .expect("tint");
        engine.set_tint(material.wash());
        engine.set_bend(1.0);
        let target = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET),
            )
        }
        .expect("probe target");
        let readback = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            )
        }
        .expect("probe readback");
        engine.draw_frame(&target).expect("draw");
        unsafe {
            readback.CopyFromBitmap(None, &target, None).expect("copy");
            let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).expect("map");
            let mut out = Vec::with_capacity((bw * bh * 4) as usize);
            for y in 0..bh {
                out.extend_from_slice(std::slice::from_raw_parts(
                    mapped.bits.add(y as usize * mapped.pitch as usize),
                    bw as usize * 4,
                ));
            }
            readback.Unmap().expect("unmap");
            let header = format!("{bw} {bh} {} {}\n", SHADOW_MARGIN, SHADOW_MARGIN);
            let mut bytes = header.into_bytes();
            bytes.extend_from_slice(&out);
            std::fs::write(r"D:\glass-frame.bin", &bytes).expect("dump");
        }
        eprintln!("dumped {bw}x{bh} from {}x{} frame", cap.frame_w, cap.frame_h);
    }

    /// The panel's shadow margin must not take the click from what is under it.
    ///
    /// CIQ-327: the panel's glass window is grown by `SHADOW_MARGIN` on every
    /// side so its contact shadow has room to fall, and that band lies over
    /// whatever the panel overlaps. A click in the band must go through to the
    /// app, not land on the pane - the glass answers `HTTRANSPARENT` for every
    /// point, margin included. This asks the window itself rather than inferring
    /// it from the ex-style, because `WS_EX_TRANSPARENT` alone was not enough for
    /// the bar and only the hit test is what the shell acts on.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn probe_panel_margin_passes_the_click_through() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{HTTRANSPARENT, WM_NCHITTEST};
        use super::*;
        let (pw, ph) = (760u32, 417u32);
        let (bw, bh) = (pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2);
        let window = GlassWindow::create(0, bw, bh).expect("panel glass");
        // Window coordinates are what WM_NCHITTEST lparam carries, and the panel
        // box starts at the margin: a point inside the panel and a point in the
        // band below it must answer the same.
        for (label, x, y) in [
            ("panel centre", bw / 2, bh / 2),
            ("margin below the panel", bw / 2, SHADOW_MARGIN + ph + SHADOW_MARGIN / 2),
            ("margin right of the panel", SHADOW_MARGIN + pw + SHADOW_MARGIN / 2, bh / 2),
            ("margin above the panel", bw / 2, SHADOW_MARGIN / 2),
        ] {
            let lparam = ((y as isize) << 16) | (x as isize & 0xffff);
            // The window's own procedure, asked the way the shell asks it.
            let answer =
                unsafe { glass_wndproc(window.hwnd(), WM_NCHITTEST, WPARAM(0), LPARAM(lparam)) };
            eprintln!("{label}: HT={}", answer.0);
            assert_eq!(
                answer.0 as i32, HTTRANSPARENT as i32,
                "{label} must pass the click through"
            );
        }
    }

    /// Probe: is the strip's own text in the frame the pane reads?
    ///
    /// The rim can only bend our text if our text is in the duplicator's output,
    /// and a GDI screenshot is not that output: `WDA_EXCLUDEFROMCAPTURE` can hide a
    /// window from `CopyFromScreen` while a child HWND still reaches the
    /// duplication. So this asks the duplication itself - the same `cap.mirror`
    /// the pane samples - and counts text-shaped pixels in the strip's clock box.
    /// Run with the bar up: 0 means the rim has nothing of ours to read.
    #[test]
    #[ignore = "requires Windows GPU and a running bar; run explicitly with --ignored"]
    fn probe_bar_text_is_not_in_the_pane_source() {
        use super::*;
        let (pw, ph) = (1920u32, 30u32);
        let (bw, bh) = (pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2);
        let window = GlassWindow::create(0, bw, bh).expect("cloaked probe window");
        let gpu = Gpu::acquire(window.hwnd()).expect("gpu");
        let mut engine =
            Engine::build(&gpu, window.hwnd(), bw, bh, pw, ph, 0.0).expect("bar engine");
        let monitor =
            unsafe { MonitorFromWindow(window.hwnd(), MONITOR_DEFAULTTONEAREST) };
        let mut cap = Capture::start(&engine.device, monitor).expect("desktop duplication");
        let ok = refresh_mirror(&mut cap, &engine.context, 500);
        eprintln!("mirror refreshed: {ok}");
        let pad = BLUR_PAD as i32;
        let want_x = -pad;
        let want_y = -pad;
        let (bx, by, cw, ch) = clamp_panel_box(
            want_x,
            want_y,
            pw + BLUR_PAD * 2,
            ph + BLUR_PAD * 2,
            0,
            0,
            cap.frame_w,
            cap.frame_h,
        );
        let dx = clamp_offset(bx, want_x);
        let dy = clamp_offset(by, want_y);
        engine
            .copy_crop(&cap.mirror, bx, by, cw, ch, dx, dy)
            .expect("crop");
        // Read the copy back and count text-shaped pixels where the clock sits.
        let sample = engine.sample_backdrop().expect("sample");
        let mut material = Material { fresh: true, ..settled(None, true) };
        material.update(&sample);
        engine
            .update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)
            .expect("tint");
        engine.set_tint(material.wash());
        engine.set_bend(0.0);
        let target = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET),
            )
        }
        .expect("probe target");
        let readback = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                None,
                0,
                &bitmap_props(
                    windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                        | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ),
            )
        }
        .expect("probe readback");
        engine.draw_frame(&target).expect("draw");
        unsafe {
            readback.CopyFromBitmap(None, &target, None).expect("copy");
            let mapped = readback.Map(
                windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ,
            )
            .expect("map");
            // The clock box in the strip: right end, the strip's own rows.
            let x0 = SHADOW_MARGIN + 1700;
            let x1 = SHADOW_MARGIN + 1920;
            let y0 = SHADOW_MARGIN;
            let y1 = SHADOW_MARGIN + ph;
            let mut luma = Vec::new();
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = mapped.bits.add(
                        (y as usize * mapped.pitch as usize) + x as usize * 4,
                    );
                    luma.push(0.0722 * *p as f32 + 0.7152 * *p.add(1) as f32 + 0.2126 * *p.add(2) as f32);
                }
            }
            readback.Unmap().expect("unmap");
            luma.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let p50 = luma[luma.len() / 2];
            let dark = luma.iter().filter(|v| **v < p50 - 40.0).count();
            eprintln!(
                "clock box in the pane's source: p50={:.0} dark_text_px={dark}",
                p50
            );
        }
    }

    /// Probe: does the rim reach the strip's right end?
    ///
    /// The owner reported the bottom line softening a couple px before the right
    /// screen edge after the left corner was fixed. This renders the bar's own
    /// geometry (1920x30, radius 0) over a real desktop frame and prints the rim's
    /// peak luminance per column, so the taper - if any - is a number here rather
    /// than a photo.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn probe_bar_rim_reaches_the_right_end() {
        use super::*;
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
        let (pw, ph) = (1920u32, 30u32);
        let (bw, bh) = (pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2);
        let window = GlassWindow::create(0, bw, bh).expect("cloaked probe window");
        let gpu = Gpu::acquire(window.hwnd()).expect("gpu");
        let mut engine =
            Engine::build(&gpu, window.hwnd(), bw, bh, pw, ph, 0.0).expect("bar engine");
        let monitor =
            unsafe { MonitorFromWindow(window.hwnd(), MONITOR_DEFAULTTONEAREST) };
        let mut cap = Capture::start(&engine.device, monitor).expect("desktop duplication");
        let ok = refresh_mirror(&mut cap, &engine.context, 500);
        eprintln!("mirror refreshed: {ok}");
        let pad = BLUR_PAD as i32;
        let want_x = -pad;
        let want_y = -pad;
        let (bx, by, cw, ch) = clamp_panel_box(
            want_x,
            want_y,
            pw + BLUR_PAD * 2,
            ph + BLUR_PAD * 2,
            0,
            0,
            cap.frame_w,
            cap.frame_h,
        );
        let dx = clamp_offset(bx, want_x);
        let dy = clamp_offset(by, want_y);
        engine
            .copy_crop(&cap.mirror, bx, by, cw, ch, dx, dy)
            .expect("crop");
        let sample = engine.sample_backdrop().expect("sample");
        let mut material = Material { fresh: true, ..settled(None, true) };
        material.update(&sample);
        engine
            .update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material)
            .expect("tint");
        engine.set_tint(material.wash());
        engine.set_bend(1.0);
        let target = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET),
            )
        }
        .expect("probe target");
        let readback = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: bw, height: bh },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            )
        }
        .expect("probe readback");
        engine.draw_frame(&target).expect("draw");
        unsafe {
            readback.CopyFromBitmap(None, &target, None).expect("copy");
            let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).expect("map");
            let row = |y: u32, x: u32| -> f32 {
                let p = mapped.bits.add((y as usize * mapped.pitch as usize) + x as usize * 4);
                let (b, g, r) = (*p, *p.add(1), *p.add(2));
                0.0722 * b as f32 + 0.7152 * g as f32 + 0.2126 * r as f32
            };
            // The strip's own rows: the buffer carries SHADOW_MARGIN above and
            // below it, so its bottom edge is SHADOW_MARGIN + ph - 1.
            let bottom = SHADOW_MARGIN + ph - 1;
            let mut prev: Option<f32> = None;
            for x in [0u32, 1, 2, 4, 8, 16, 100, 960, 1800, 1900, 1904, 1908, 1910, 1912, 1914, 1916, 1918, 1919] {
                let mut peak = 0.0f32;
                for y in bottom.saturating_sub(4)..=bottom {
                    peak = peak.max(row(y, x + SHADOW_MARGIN));
                }
                let step = prev.map(|p| peak - p).unwrap_or(0.0);
                prev = Some(peak);
                eprintln!("x={x:>4} rim={peak:7.2} d={step:+7.2}");
            }
            // A 2-up zoom of both ends, so the corners can be looked at: the
            // live strip is capture-excluded, this dump is the only picture of it.
            const END: u32 = 80;
            const ZOOM: u32 = 8;
            const GAP: u32 = 8;
            let out_w = (END * ZOOM * 2) + GAP;
            let out_h = ph * ZOOM;
            let mut out = vec![0u8; (out_w * out_h * 4) as usize];
            for y in 0..out_h {
                for x in 0..out_w {
                    let (src_x, local_x) = if x < END * ZOOM {
                        (x / ZOOM, x % ZOOM)
                    } else if x >= END * ZOOM + GAP {
                        let lx = x - END * ZOOM - GAP;
                        (pw - END + lx / ZOOM, lx % ZOOM)
                    } else {
                        out[((y * out_w + x) * 4 + 3) as usize] = 255;
                        continue;
                    };
                    let _ = local_x;
                    let sy = SHADOW_MARGIN + y / ZOOM;
                    let sx = SHADOW_MARGIN + src_x;
                    let p = mapped.bits.add(
                        (sy as usize * mapped.pitch as usize) + sx as usize * 4,
                    );
                    let d = ((y * out_w + x) * 4) as usize;
                    out[d] = *p.add(2);
                    out[d + 1] = *p.add(1);
                    out[d + 2] = *p;
                    out[d + 3] = 255;
                }
            }
            readback.Unmap().expect("unmap");
            let file = std::fs::File::create("D:/bar-rim.png").expect("png");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), out_w, out_h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().expect("hdr").write_image_data(&out).expect("data");
            eprintln!("wrote D:/bar-rim.png {out_w}x{out_h} (left end | right end)");
        }
    }

    /// Probe: find a horizontal *blur* strip. The source is vertical stripes
    /// constant down every column, so each row's contrast in x measures how
    /// much that row is blurred. A strip is a run of rows whose contrast
    /// differs from the rows around it - visible as a band, not a shift.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn probe_scan_rows_for_a_blur_strip() {
        use super::*;
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
        for (pw, ph) in [(760u32, 60u32), (760, 120), (760, 417), (760, 520)] {
            let (bw, bh) = (pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2);
            let window = GlassWindow::create(0, bw, bh).expect("cloaked probe window");
            let mut engine = Engine::build_for_test(window.hwnd(), bw, bh, pw, ph).expect("engine");
            let (sw, sh) = (pw + BLUR_PAD * 2, ph + BLUR_PAD * 2);
            let mut stripes = Vec::with_capacity((sw * sh * 4) as usize);
            for _ in 0..sh {
                for x in 0..sw {
                    let level = if (x / 3) % 2 == 0 { 60u8 } else { 225 };
                    stripes.extend_from_slice(&[level, level, level, 255]);
                }
            }
            engine.upload_source(&stripes, sw, sh).expect("upload");
            // Production material state: tint, local tint and resting bend.
            let mut sample = vec![0u8; (SAMPLE_W * SAMPLE_H * 4) as usize];
            for (i, px) in sample.chunks_mut(4).enumerate() {
                let v = if (i as u32 / SAMPLE_W) < SAMPLE_H / 2 { 200u8 } else { 120 };
                px.copy_from_slice(&[v, v, v, 255]);
            }
            let mut material = Material { fresh: true, ..settled(None, true) };
            material.update(&sample);
            engine.update_local_tint(&sample, SAMPLE_W, SAMPLE_H, &material).expect("tint");
            engine.set_tint(material.wash());
            engine.set_bend(1.0);
            let target = unsafe {
                engine.d2d.CreateBitmap(
                    D2D_SIZE_U { width: bw, height: bh },
                    None,
                    0,
                    &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET),
                )
            }
            .expect("target");
            let readback = unsafe {
                engine.d2d.CreateBitmap(
                    D2D_SIZE_U { width: bw, height: bh },
                    None,
                    0,
                    &bitmap_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
                )
            }
            .expect("readback");
            engine.draw_frame(&target).expect("draw");
            let band = super::bezel_band(ph.min(pw) as f32) as u32 + 3;
            let rows: Vec<f32> = unsafe {
                readback.CopyFromBitmap(None, &target, None).expect("copy");
                let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).expect("map");
                let mut series = Vec::with_capacity(ph as usize);
                for y in 0..ph {
                    let row = std::slice::from_raw_parts(
                        mapped.bits.add((SHADOW_MARGIN + y) as usize * mapped.pitch as usize),
                        bw as usize * 4,
                    );
                    let (mut sum, mut sum2, mut n) = (0.0f32, 0.0f32, 0.0f32);
                    for x in band..pw - band {
                        let v = row[((SHADOW_MARGIN + x) * 4) as usize] as f32;
                        sum += v;
                        sum2 += v * v;
                        n += 1.0;
                    }
                    let mean = sum / n;
                    series.push((sum2 / n - mean * mean).max(0.0).sqrt());
                }
                readback.Unmap().expect("unmap");
                series
            };
            let mut worst: Vec<(f32, u32)> = Vec::new();
            for y in 0..ph {
                let mut around = Vec::new();
                for d in -8i32..=8 {
                    let j = y as i32 + d;
                    if d != 0 && j >= 0 && (j as u32) < ph {
                        around.push(rows[j as usize]);
                    }
                }
                around.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let base = around[around.len() / 2];
                worst.push(((rows[y as usize] - base).abs(), y));
            }
            worst.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
            eprintln!(
                "panel {pw}x{ph}: band {:.1}, interior columns {band}..{}, worst rows (delta contrast, row): {:?}",
                super::bezel_band(ph.min(pw) as f32),
                pw - band,
                &worst[..10.min(worst.len())]
            );
            if ph <= 64 {
                let series: Vec<String> = rows.iter().map(|v| format!("{v:.0}")).collect();
                eprintln!("  per-row contrast: {}", series.join(" "));
            }
        }
    }

    /// Probe: the effect graph must treat every output row alike. The source
    /// is constant down each column, so any row-to-row difference in the
    /// output is a graph artifact, not the picture.
    #[test]
    #[ignore = "requires Windows GPU; run explicitly with --ignored"]
    fn probe_row_invariance_at_panel_size() {
        use super::*;
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
        let (pw, ph) = (760u32, 417u32);
        let window = GlassWindow::create(0, pw + SHADOW_MARGIN * 2, ph + SHADOW_MARGIN * 2)
            .expect("cloaked probe window");
        let mut engine = Engine::build_for_test(
            window.hwnd(),
            pw + SHADOW_MARGIN * 2,
            ph + SHADOW_MARGIN * 2,
            pw,
            ph,
        )
        .expect("engine");
        let (w, h) = (pw + BLUR_PAD * 2, ph + BLUR_PAD * 2);
        let target = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: pw, height: ph },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET),
            )
        }
        .expect("target");
        let readback = unsafe {
            engine.d2d.CreateBitmap(
                D2D_SIZE_U { width: pw, height: ph },
                None,
                0,
                &bitmap_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            )
        }
        .expect("readback");
        let draw = |engine: &Engine, pixels: &[u8], bend: f32| -> Vec<u8> {
            engine.upload_source(pixels, w, h).expect("upload");
            engine.set_bend(bend);
            unsafe {
                engine.d2d.SetTarget(&target);
                engine.d2d.BeginDraw();
                let rect = D2D_RECT_F {
                    left: BLUR_PAD as f32,
                    top: BLUR_PAD as f32,
                    right: (BLUR_PAD + pw) as f32,
                    bottom: (BLUR_PAD + ph) as f32,
                };
                let image = effect_output(&engine.optical_output).unwrap();
                engine
                    .d2d
                    .DrawImage(
                        Some(&image),
                        None,
                        Some(&rect),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                engine.d2d.EndDraw(None, None).expect("probe draw");
                engine.d2d.SetTarget(None);
                readback.CopyFromBitmap(None, &target, None).expect("copy");
                let mapped = readback.Map(D2D1_MAP_OPTIONS_READ).expect("map");
                let mut out = Vec::with_capacity((pw * ph * 4) as usize);
                for y in 0..ph {
                    out.extend_from_slice(std::slice::from_raw_parts(
                        mapped.bits.add(y as usize * mapped.pitch as usize),
                        pw as usize * 4,
                    ));
                }
                readback.Unmap().expect("unmap");
                out
            }
        };
        // Vertical stripes: constant down every column.
        let mut stripes = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..h {
            for x in 0..w {
                let level = if (x / 8) % 2 == 0 { 40 } else { 230 } as u8;
                stripes.extend_from_slice(&[level, level, level, 255]);
            }
        }
        for bend in [0.0f32, 1.0] {
            let out = draw(&engine, &stripes, bend);
            let row = |y: u32| -> &[u8] {
                let start = (y * pw * 4) as usize;
                &out[start..start + (pw * 4) as usize]
            };
            // Interior columns only: the rim is meant to differ row to row.
            let inner = |r: &[u8]| -> Vec<i32> {
                (60..pw - 60).map(|x| r[(x * 4) as usize] as i32).collect()
            };
            let mut worst = (0i32, 0u32);
            for y in 1..ph {
                let (a, b) = (inner(row(y - 1)), inner(row(y)));
                let d = a.iter().zip(&b).map(|(p, q)| (p - q).abs()).max().unwrap_or(0);
                if d > worst.0 {
                    worst = (d, y);
                }
            }
            eprintln!(
                "bend {bend}: worst row-to-row diff {} at row {} of {ph}",
                worst.0, worst.1
            );
            // A shift shows as a spike; report every row that is off the norm.
            let mut spikes = Vec::new();
            for y in 1..ph {
                let (a, b) = (inner(row(y - 1)), inner(row(y)));
                let d: i32 = a.iter().zip(&b).map(|(p, q)| (p - q).abs()).sum();
                if d > 4000 {
                    spikes.push((y, d));
                }
            }
            eprintln!("bend {bend}: {} rows over threshold: {:?}", spikes.len(), spikes);
        }
        // A hard vertical edge at the panel's horizontal centre: the lens does
        // not displace there, so any per-row drift of the edge is a graph
        // artifact. Sub-pixel, from the 50% crossing of the blurred step.
        let mut step = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..h {
            for x in 0..w {
                let level = if x < BLUR_PAD + pw / 2 { 40u8 } else { 230 };
                step.extend_from_slice(&[level, level, level, 255]);
            }
        }
        for bend in [0.0f32, 1.0] {
            let out = draw(&engine, &step, bend);
            let mut drift = (0.0f32, 0.0f32, 0u32); // min, max, row of max
            let mut at = |y: u32| {
                let row = &out[(y * pw * 4) as usize..((y + 1) * pw * 4) as usize];
                // Walk the crossing left to right, interpolating the 50% point.
                for x in 260..500u32 {
                    let a = row[(x * 4) as usize] as f32;
                    let b = row[((x + 1) * 4) as usize] as f32;
                    if a < 135.0 && b >= 135.0 {
                        return x as f32 + (135.0 - a) / (b - a).max(0.001);
                    }
                }
                f32::NAN
            };
            let mut xs = Vec::new();
            for y in 0..ph {
                let x = at(y);
                if x.is_finite() {
                    xs.push((y, x));
                }
            }
            let base = xs.iter().map(|(_, x)| *x).sum::<f32>() / xs.len() as f32;
            for (y, x) in &xs {
                let d = x - base;
                if d < drift.0 {
                    drift.0 = d;
                }
                if d > drift.1 {
                    drift = (drift.0, d, *y);
                }
            }
            let upper: Vec<f32> = xs.iter().filter(|(y, _)| *y + 40 < ph / 2).map(|(_, x)| *x).collect();
            let lower: Vec<f32> = xs.iter().filter(|(y, _)| *y > ph / 2 + 40).map(|(_, x)| *x).collect();
            let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
            eprintln!(
                "bend {bend}: edge x mean {base:.3}, drift {:.3}..{:.3} at row {}, upper {:.3} lower {:.3} (delta {:.3})",
                drift.0,
                drift.1,
                drift.2,
                mean(&upper),
                mean(&lower),
                mean(&lower) - mean(&upper),
            );
        }
    }

    /// A capture's blacked-out rectangle is exact zeros; the downsample can
    /// round a channel to 1-2, which is still black. Anything brighter, or any
    /// coloured pixel, is a picture.
    #[test]
    fn black_sample_is_only_black() {
        assert!(sample_is_black(&bgra(0, 0, 0, 256)));
        assert!(sample_is_black(&bgra(2, 1, 2, 256)));
        assert!(!sample_is_black(&bgra(3, 3, 3, 256)));
        let mut one_lit = bgra(0, 0, 0, 256);
        one_lit[4 * 100 + 2] = 40;
        assert!(!sample_is_black(&one_lit), "one red pixel is a picture");
        assert!(!sample_is_black(&[]), "no sample proves nothing");
    }

    /// Excluding the page and then seeing nothing but black over the strip is the
    /// f317bcee failure: the guard trips once the settle has passed and enough
    /// frames agree, and stays tripped.
    #[test]
    fn blackout_guard_trips_on_black_after_exclusion() {
        let mut guard = BlackoutGuard::default();
        // The page is in the capture and the strip holds a picture.
        assert!(!guard.observe(false, false, 0));
        // Excluded: frames inside the settle do not count, black or not.
        assert!(!guard.observe(true, true, 1_000));
        assert!(!guard.observe(true, true, 1_000 + BLACKOUT_SETTLE_MS - 1));
        let mut tripped_at = None;
        for i in 0..BLACKOUT_FRAMES {
            if guard.observe(true, true, 1_000 + BLACKOUT_SETTLE_MS + u64::from(i) * 16) {
                tripped_at = Some(i);
            }
        }
        assert_eq!(tripped_at, Some(BLACKOUT_FRAMES - 1));
        // Sticky: it reports once and never again.
        assert!(!guard.observe(true, true, 5_000));
        assert!(!guard.observe(false, false, 6_000));
        assert!(!guard.observe(true, true, 7_000));
    }

    /// A black wallpaper reads black with the page in the capture too, so the
    /// exclusion cannot be blamed, and a single picture frame resets the count.
    #[test]
    fn blackout_guard_ignores_black_desktops_and_pictures() {
        let mut wallpaper = BlackoutGuard::default();
        assert!(!wallpaper.observe(false, true, 0));
        for i in 0..20 {
            assert!(!wallpaper.observe(true, true, 1_000 + i * 16));
        }

        let mut flicker = BlackoutGuard::default();
        assert!(!flicker.observe(false, false, 0));
        let t = 1_000 + BLACKOUT_SETTLE_MS;
        assert!(!flicker.observe(true, true, 1_000));
        for i in 0..u64::from(BLACKOUT_FRAMES - 1) {
            assert!(!flicker.observe(true, true, t + i));
        }
        assert!(!flicker.observe(true, false, t + 100), "a picture resets the run");
        for i in 0..u64::from(BLACKOUT_FRAMES - 1) {
            assert!(!flicker.observe(true, true, t + 200 + i));
        }
        assert!(flicker.observe(true, true, t + 300));
    }

    /// Re-including the page and excluding it again restarts the settle.
    #[test]
    fn blackout_guard_restarts_the_settle_per_exclusion() {
        let mut guard = BlackoutGuard::default();
        assert!(!guard.observe(false, false, 0));
        assert!(!guard.observe(true, true, 100));
        assert!(!guard.observe(false, false, 200));
        // A new exclusion at 10_000: the old start must not count.
        for i in 0..u64::from(BLACKOUT_FRAMES) {
            assert!(!guard.observe(true, true, 10_000 + i));
        }
    }
}
