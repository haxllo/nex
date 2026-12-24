//! Opt-in native launcher material. GPUI 0.2.2 binds the top DirectComposition
//! tree on the launcher HWND; the lower tree on the *same* excluded HWND holds
//! the optical Glass surface from `refraction::live`: no sibling to align,
//! cloak, focus, clip or independently exclude.
//!
//! The launcher is one full-window sheet sized to its own client rect, with
//! the same 16-DIP corner radius as its rounded contour. Its height changes
//! between compact search, results and the app library; on the live surface
//! that is a geometry change, so the worker re-clips in place from the
//! retained backdrop frame while the finished frame stays on its screen
//! pixels. Opaque until a verified frame for the exact placement lands.
pub(super) mod gate;
pub(super) mod geometry;
pub(super) mod palette;
pub(super) mod source;
#[cfg(test)]
mod optics_test;

use super::{
    BLUR_PAD, CORNER_RADIUS, Gpu, Presenter,
    external::Rect,
    glass_ps::{self, InkTone},
    live::{Backdrop, Face, Glass, Plan, Policy, Sheet},
};
use crate::config::PanelBackground;
use crate::overlay::gpui_theme::ThemeMode;
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, OnceLock, atomic::{AtomicBool, Ordering}},
};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, ID3D11RenderTargetView};

impl InkTone {
    pub(crate) fn mode(self) -> ThemeMode {
        match self {
            Self::White => ThemeMode::Dark,
            Self::Black => ThemeMode::Light,
        }
    }
}

/// The launcher's own rounded contour radius in DIP; the sheet silhouette
/// matches it so there is no double edge (CORNER_RADIUS, kept in sync by a
/// test).
const RADIUS_DIP: u16 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LauncherOptics {
    Liquid,
    OpticalBaseline,
    ClassicCorner,
    ClassicUnfolded,
}

impl LauncherOptics {
    fn parse(value: Option<&str>) -> Self {
        match value {
            None | Some("liquid") => Self::Liquid,
            Some("classic-corner") => Self::ClassicCorner,
            Some("classic-unfolded") => Self::ClassicUnfolded,
            _ => Self::OpticalBaseline,
        }
    }

    fn adapts_ink(self) -> bool { matches!(self, Self::ClassicUnfolded | Self::Liquid) }

    #[allow(dead_code)]
    fn for_process() -> Self {
        static PROFILE: OnceLock<LauncherOptics> = OnceLock::new();
        *PROFILE.get_or_init(|| {
            Self::parse(std::env::var("NEX_GPUI_LAUNCHER_GLASS_PROFILE").ok().as_deref())
        })
    }
}

static DISPLAY_CONSENT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_display_consent(allowed: bool) {
    DISPLAY_CONSENT.store(allowed, Ordering::Release);
}

fn display_allowed() -> bool {
    DISPLAY_CONSENT.load(Ordering::Acquire) || preview_override()
}

pub(in crate::overlay) fn preview_override() -> bool {
    static PREVIEW: OnceLock<bool> = OnceLock::new();
    *PREVIEW.get_or_init(|| {
        monitor_preview_allowed(std::env::var("NEX_GPUI_LAUNCHER_MATERIALS").ok().as_deref())
    })
}

fn monitor_preview_allowed(value: Option<&str>) -> bool {
    value == Some("allow-monitor-capture")
}

pub(crate) fn requested(background: PanelBackground, excluded: bool) -> bool {
    background == PanelBackground::Glass
        && excluded
        && display_allowed()
        && super::enabled()
        && crate::overlay::platform::transparency_enabled()
}

// WGC timestamps use the compositor's QPC clock in 100 ns units. A frame
// queued before this exact placement must never open the foreground gate.
pub(super) fn now_qpc() -> Option<i64> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    let (mut count, mut hz) = (0, 0);
    if unsafe {
        QueryPerformanceFrequency(&mut hz) == 0 || QueryPerformanceCounter(&mut count) == 0
    } || hz <= 0
    {
        return None;
    }
    i64::try_from(i128::from(count) * 10_000_000 / i128::from(hz)).ok()
}

pub(in crate::overlay) fn capture_excluded(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };
    let mut affinity = 0;
    (unsafe { GetWindowDisplayAffinity(hwnd as _, &mut affinity) != 0 })
        && affinity == WDA_EXCLUDEFROMCAPTURE
}

fn owner_visible(hwnd: isize) -> bool {
    crate::overlay::gpui_host::owner_hwnd() == Some(hwnd)
        && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd as _) != 0 }
}

thread_local! {
    /// The launcher's optical owner. `present()` (posted placement) publishes
    /// the plan; GPUI render reads the face and starts the lens once the
    /// clipped Acrylic target is released. Both run on the owner thread.
    static GLASS: RefCell<Glass> = RefCell::new(new_glass());
    static EPOCH: Cell<u32> = const { Cell::new(0) };
    static LAST: Cell<(Option<InkTone>, bool, bool, bool, bool, bool)> =
        const { Cell::new((None, false, false, false, false, false)) };
}

fn new_glass() -> Glass {
    Glass::new(Policy {
        valid: Arc::new(|plan: &Plan| {
            requested(PanelBackground::Glass, capture_excluded(plan.hwnd))
                && owner_visible(plan.hwnd)
        }),
        // Only enqueue a paint. Never enter GPUI or wait on the HWND from
        // the capture worker. The owner reads its current generation at draw.
        wake: Arc::new(|| {
            if let Some(hwnd) = crate::overlay::gpui_host::owner_hwnd() {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        hwnd as _, 0x0400 + 5, 0, 0,
                    );
                }
            }
        }),
        role: "Launcher",
        source: "display-backdrop",
        second: None,
    })
}

/// The plan for one launcher placement: a single sheet covering the whole
/// physical client, padded and clamped inside the monitor it is on.
fn measure(
    hwnd: isize,
    monitor: isize,
    (left, top, right, bottom): (i32, i32, i32, i32),
    (x, y, w, h): (i32, i32, i32, i32),
    (sx, sy, sw, sh): (i32, i32, i32, i32),
    clip: Option<(i32, i32, i32, i32)>,
    dpi: u32,
) -> Option<Plan> {
    if !requested(PanelBackground::Glass, capture_excluded(hwnd)) || !owner_visible(hwnd) {
        return None;
    }
    if !(96..=768).contains(&dpi) {
        return None;
    }
    let w = u32::try_from(w).ok().filter(|w| *w > 0)?;
    let h = u32::try_from(h).ok().filter(|h| *h > 0)?;
    let sheet = Sheet {
        x: u32::try_from(sx).ok()?, y: u32::try_from(sy).ok()?,
        w: u32::try_from(sw).ok()?, h: u32::try_from(sh).ok()?,
        radius_dip: RADIUS_DIP,
    shape: crate::overlay::dock_shape::SheetShape::Rounded,
    };
    let display = source::Display {
        monitor,
        rect: Rect { l: left, t: top, r: right, b: bottom },
    };
    // During a directional reveal the sheet approaches the reserved
    // AppBar/Dock edges. Keep the padded sample within the work area rather
    // than asking to sample an overlapping, potentially non-excluded shell
    // surface. Normal settled Launcher optics keep their original bounds.
    let plan = if let Some((l, t, r, b)) = clip {
        let client = Sheet { x: 0, y: 0, w, h, radius_dip: RADIUS_DIP, shape: crate::overlay::dock_shape::SheetShape::Rounded };
        Plan::measure_within(
            hwnd, EPOCH.get(), (w, h), dpi, [Some(client), None], (x, y),
            Backdrop::Display(display), Rect { l, t, r, b },
        )?.reveal_sheet(sheet)
    } else {
        Plan::measure(
            hwnd, EPOCH.get(), (w, h), dpi, [Some(sheet), None], (x, y),
            Backdrop::Display(display),
        )
    }?;
    super::external::own_windows_excluded(&plan.areas(), Some(hwnd)).then_some(plan)
}

pub(crate) fn present(
    hwnd: isize,
    monitor: isize,
    bounds: windows_sys::Win32::Foundation::RECT,
    client: (i32, i32, i32, i32),
    sheet: (i32, i32, i32, i32),
    clip: Option<(i32, i32, i32, i32)>,
    dpi: u32,
    background: PanelBackground,
    fade: f32,
) {
    if background != PanelBackground::Glass {
        return stop();
    }
    let bid = (
        bounds.left,
        bounds.top,
        bounds.right,
        bounds.bottom,
    );
    let plan = measure(hwnd, monitor, bid, client, sheet, clip, dpi)
        .map(|plan| plan.with_fade(fade));
    GLASS.with(|cell| {
        let mut glass = cell.borrow_mut();
        glass.retry();
        glass.select(plan);
    });
}

pub(crate) fn begin_show() {
    stop();
    EPOCH.set(EPOCH.get().wrapping_add(1));
}

pub(crate) fn stop() {
    GLASS.with(|cell| cell.borrow_mut().stop());
}

pub(crate) fn failed() -> bool {
    GLASS.with(|cell| cell.borrow().failed())
}

pub(crate) fn wants_lens() -> bool {
    GLASS.with(|cell| cell.borrow().wants_lens())
}

pub(crate) fn busy() -> bool {
    GLASS.with(|cell| cell.borrow().busy())
}

/// The worker requests a GPUI paint when the current lens is presented.
pub(crate) fn defer_repaint() -> bool {
    GLASS.with(|cell| cell.borrow().defer_repaint())
}

pub(crate) fn startable() -> Option<Plan> {
    GLASS.with(|cell| cell.borrow().startable())
}

/// The published plan was refused before starting and awaits a new placement.
pub(crate) fn declined() -> bool {
    GLASS.with(|cell| cell.borrow().declined())
}

pub(crate) fn start(plan: Plan) -> bool {
    GLASS.with(|cell| cell.borrow_mut().start(plan))
}

pub(crate) fn decline(plan: Plan) -> bool {
    GLASS.with(|cell| cell.borrow_mut().decline(plan))
}

pub(crate) fn face() -> Face {
    GLASS.with(|cell| cell.borrow().faces()[0])
}

pub(crate) fn ink() -> Option<InkTone> {
    face().live
}

#[cfg(test)]
pub(crate) fn live() -> bool {
    ink().is_some()
}

pub(crate) fn changed() -> bool {
    let now = GLASS.with(|cell| {
        let glass = cell.borrow();
        (
            glass.faces()[0].live,
            glass.wants_lens(),
            glass.busy(),
            glass.failed(),
            glass.startable().is_some(),
            glass.declined(),
        )
    });
    LAST.replace(now) != now
}

pub(super) fn material_target(gpu: &Gpu, presenter: &Presenter) -> Result<ID3D11RenderTargetView, String> {
    let back: ID3D11Texture2D =
        unsafe { presenter.swapchain.GetBuffer(0) }.map_err(|e| format!("buffer: {e}"))?;
    let mut target = None;
    unsafe {
        gpu.device
            .CreateRenderTargetView(&back, None, Some(&mut target))
    }
    .map_err(|e| format!("target: {e}"))?;
    target.ok_or_else(|| "empty target".into())
}

pub(super) fn classic_unfolded_look() -> glass_ps::Look {
    profile_look(PanelBackground::Glass, LauncherOptics::ClassicUnfolded)
        .expect("Glass always has an optical preset")
}

/// Shared by the Launcher, Dock strip and picker, and AppBar popovers.
/// Preserve the screen registration of the center, even on a resize. Every
/// live sheet zooms the backdrop a little (LIQUID_ZOOM) and softens it with the
/// same subtle blur (LIQUID_BLUR), frost kept even to the edge (rim_frost 1.0),
/// before the lens displacement — all glass windows match and the rim never
/// leaves a sharp ring.
pub(super) fn liquid_look() -> glass_ps::Look {
    glass_ps::Look {
        bezel: 0.44,
        max_bezel: 24.0,
        zoom: glass_ps::LIQUID_ZOOM,
        blur: glass_ps::LIQUID_BLUR,
        rim_frost: 1.0,
        dispersion: 0.018,
        saturate: 1.06,
        rim: 0.24,
        rim_width: 0.58,
        liquid: true,
        ..classic_unfolded_look()
    }
}

fn profile_look(background: PanelBackground, optics: LauncherOptics) -> Option<glass_ps::Look> {
    if optics == LauncherOptics::Liquid {
        return (background == PanelBackground::Glass).then(liquid_look);
    }
    let mut look = launcher_look(background)?;
    look.classic_corner = matches!(optics, LauncherOptics::ClassicCorner | LauncherOptics::ClassicUnfolded);
    look.classic_unfolded = optics == LauncherOptics::ClassicUnfolded;
    look.live_ink = optics.adapts_ink();
    Some(look)
}

fn launcher_look(background: PanelBackground) -> Option<glass_ps::Look> {
    if background != PanelBackground::Glass {
        return None;
    }
    // The WebView launcher before #706 called this exact constructor in
    // Engine::present_shader. Keep its Snell bend, shoulder, center detail,
    // subtle dispersion and light. The historical tint is off; the sharper
    // shoulder now shares the body's 2-DIP softness.
    let mut look = glass_ps::Look::clear([0.; 4]);
    look.rim_frost = 1.;
    look.balance_frost = true;
    look.shadow[0] = 0.; // same-HWND client has no outside shadow bounds
    Some(look)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::refraction::external::Rect;

    #[test]
    fn launcher_sheet_fits_its_own_window_sizes_and_clamps_to_the_monitor() {
        // Compact search, results and app library at 100/125/150%.
        for dpi in [96u32, 120, 144] {
            let px = |dip: u32| (dip * dpi + 48) / 96;
            let monitor = (-1920, 0, 0, 1080);
            for height in [60, 186, 520] {
                let size = (px(760), px(height));
                // Keep the full lens padding inside the 1080-pixel-tall monitor
                // at every scale: the tall library at 150% nearly fills it.
                let top = 270.min(1080 - size.1 as i32 - px(BLUR_PAD) as i32);
                let origin = (-1920 + (1920 - size.0 as i32) / 2, top);
                let sheet = Sheet { x: 0, y: 0, w: size.0, h: size.1, radius_dip: RADIUS_DIP, shape: crate::overlay::dock_shape::SheetShape::Rounded };
                let display = source::Display {
                    monitor: 7,
                    rect: Rect { l: monitor.0, t: monitor.1, r: monitor.2, b: monitor.3 },
                };
                let plan = Plan::measure(
                    11, 0, size, dpi, [Some(sheet), None], origin, Backdrop::Display(display),
                )
                .expect("fits inside the monitor");
                let crop = plan.geometry.planes[0].unwrap().crop;
                assert_eq!(crop.panel, size);
                assert_eq!(crop.pad, px(BLUR_PAD));
                assert_eq!(plan.geometry.planes[1], None);
                assert_eq!(plan.geometry.planes[0].unwrap().sheet.radius_dip, 16);
            }
            // A launcher at the very top of its monitor loses the top pad
            // instead of moving the desktop or sampling outside.
            let size = (px(760), px(60));
            let sheet = Sheet { x: 0, y: 0, w: size.0, h: size.1, radius_dip: RADIUS_DIP, shape: crate::overlay::dock_shape::SheetShape::Rounded };
            let display = source::Display {
                monitor: 7,
                rect: Rect { l: 0, t: 0, r: 1920, b: 1080 },
            };
            let plan = Plan::measure(
                11, 0, size, dpi, [Some(sheet), None], (0, 0), Backdrop::Display(display),
            )
            .expect("clamped pad still fits");
            assert_eq!(plan.geometry.planes[0].unwrap().crop.pad, 0);
        }
    }

    #[test]
    fn launcher_material_consent_cannot_be_inherited_from_other_surfaces() {
        assert!(monitor_preview_allowed(Some("allow-monitor-capture")));
        for value in [None, Some(""), Some("1"), Some("allow-foreground-window-capture")] {
            assert!(!monitor_preview_allowed(value));
        }
        assert!(!requested(PanelBackground::Glass, false));
    }

    #[test]
    fn gpui_classic_corner_profile_is_exact_and_does_not_grant_capture() {
        use LauncherOptics::*;
        use PanelBackground::*;
        assert_eq!(LauncherOptics::parse(None), Liquid);
        assert!(profile_look(Acrylic, Liquid).is_none());
        let lens = profile_look(Glass, Liquid).unwrap();
        assert!(lens.liquid && lens.live_ink && lens.classic_unfolded);
        assert_eq!(lens.zoom, glass_ps::LIQUID_ZOOM);
        assert!(lens.zoom > 1. && lens.zoom <= 1.1);
        assert_eq!(lens.blur, glass_ps::LIQUID_BLUR);
        assert_eq!(lens.rim_frost, 1.);
        assert!(lens.blur >= 1. && lens.blur * 4. < glass_ps::ACRYLIC_BLUR);
        for value in [Some(""), Some("depth-preview"), Some("Classic-Corner")] {
            assert_eq!(LauncherOptics::parse(value), OpticalBaseline);
        }
        let selected = LauncherOptics::parse(Some("classic-corner"));
        assert_eq!(selected, ClassicCorner);
        assert!(!requested(Glass, false));
        assert!(profile_look(Acrylic, selected).is_none());
        assert!(!profile_look(Glass, OpticalBaseline).unwrap().classic_corner);
        let look = profile_look(Glass, selected).unwrap();
        assert!(look.classic_corner && look.balance_frost && !look.classic_unfolded && !look.live_ink);
        let unfolded = LauncherOptics::parse(Some("classic-unfolded"));
        assert_eq!(unfolded, ClassicUnfolded);
        assert!(profile_look(Acrylic, unfolded).is_none());
        assert!(!requested(Glass, false));
        let unfolded = profile_look(Glass, unfolded).unwrap();
        assert!(unfolded.classic_corner && unfolded.classic_unfolded && unfolded.balance_frost && unfolded.live_ink);
        assert_eq!((unfolded.zoom, unfolded.blur, unfolded.light, unfolded.tint),
                   (look.zoom, look.blur, look.light, look.tint));
        assert_eq!(look.tint, [0.; 4]);
        assert_eq!(look.shadow[0], 0.);
        assert_eq!((look.depth, look.zoom, look.blur, look.light, look.rim), (2.4, 1.03, 2., -135., 0.25));
    }

    #[test]
    fn gpui_optical_launcher_preserves_historical_optics_without_a_panel_wash() {
        use PanelBackground::*;
        assert!(!requested(Acrylic, true));
        assert!(!requested(Glass, false));
        for panel in [Black, White, Acrylic] {
            assert!(launcher_look(panel).is_none());
        }
        let lens = launcher_look(Glass).unwrap();
        assert_eq!(lens.tint, [0.; 4]);
        assert_eq!((lens.depth, lens.bezel, lens.max_bezel), (2.4, 0.421, 44.));
        assert_eq!((lens.blur, lens.zoom, lens.dispersion), (2., 1.03, 0.05));
        assert_eq!((lens.saturate, lens.lum, lens.contrast), (1.32, 1., 1.));
        assert_eq!((lens.rim, lens.rim_width, lens.shade), (0.25, 0.35, 0.03));
        assert_eq!((lens.rim_frost, lens.light), (1., -135.));
        assert!(lens.balance_frost);
        assert_eq!(lens.shadow[0], 0.);
        assert_eq!(CORNER_RADIUS, 16.);
        assert_eq!(RADIUS_DIP as f32, CORNER_RADIUS);
    }
}
