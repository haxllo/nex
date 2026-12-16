//! Opt-in native launcher material. GPUI 0.2.2 binds the top DirectComposition
//! tree. The lower tree on the *same* excluded HWND holds the optical surface:
//! no sibling to align, cloak, focus, clip or independently exclude.
//!
//! The UI sends measured geometry and polls one acknowledgement on its existing
//! mirror tick. It never waits for a frame. An old size, even A -> B -> A, and
//! a previous show each own different readiness flags. Opaque until proven.
mod gate;
mod geometry;
pub(in crate::overlay) mod settings;
mod source;

use self::{gate::Ticket, geometry::Crop};
use super::{BLUR_PAD, CORNER_RADIUS, Gpu, HWND, Presenter, glass_ps};
use crate::config::PanelBackground;
use crossbeam_channel::{Receiver, Sender, after, never, unbounded};
use std::{
    cell::{Cell, RefCell},
    time::Duration,
};
use windows::Win32::{
    Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D},
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct View {
    hwnd: isize,
    monitor: isize,
    crop: Crop,
    dpi: u32,
    background: PanelBackground,
}

#[derive(Clone)]
struct Request {
    view: View,
    ticket: Ticket,
}

struct Bridge {
    sender: Sender<Option<Request>>,
    current: Option<Request>,
}

thread_local! {
    static BRIDGE: RefCell<Option<Bridge>> = const { RefCell::new(None) };
    static LAST: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn requested(background: PanelBackground, excluded: bool) -> bool {
    !background.is_opaque()
        && excluded
        && std::env::var("NEX_GPUI_LAUNCHER_MATERIALS").as_deref() == Ok("allow-monitor-capture")
        && super::enabled()
        && crate::overlay::platform::transparency_enabled()
}

pub(crate) fn changed() -> bool {
    let now = live();
    LAST.replace(now) != now
}

pub(crate) fn live() -> bool {
    BRIDGE.with_borrow(|slot| {
        slot.as_ref()
            .and_then(|bridge| bridge.current.as_ref())
            .is_some_and(|request| request.ticket.live())
    })
}

pub(crate) fn stop() {
    BRIDGE.with_borrow_mut(|slot| {
        if let Some(bridge) = slot
            && let Some(request) = bridge.current.take()
        {
            request.ticket.retire();
            let _ = bridge.sender.send(None);
        }
    });
}

// WGC timestamps use the compositor's QPC clock in 100 ns units. A frame
// queued before this exact placement must never open the foreground gate.
fn now_qpc() -> Option<i64> {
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

pub(crate) fn present(
    hwnd: isize,
    monitor: isize,
    bounds: windows_sys::Win32::Foundation::RECT,
    client: (i32, i32, i32, i32),
    dpi: u32,
    background: PanelBackground,
) {
    let display = (bounds.left, bounds.top, bounds.right, bounds.bottom);
    let Some(crop) = Crop::measure(display, client, BLUR_PAD) else {
        return stop();
    };
    let Some(after_qpc) = now_qpc() else {
        return stop();
    };
    let view = View {
        hwnd,
        monitor,
        crop,
        dpi,
        background,
    };
    BRIDGE.with_borrow_mut(|slot| {
        if slot.is_none() {
            let (sender, commands) = unbounded();
            if std::thread::Builder::new()
                .name("gpui-launcher-material".into())
                .spawn(move || worker(commands))
                .is_err()
            {
                crate::logging::warn("[gpui] launcher material: no worker, keeping solid");
                return;
            }
            *slot = Some(Bridge {
                sender,
                current: None,
            });
        }
        let Some(bridge) = slot else { return };
        if bridge.current.as_ref().is_some_and(|r| r.view == view) {
            return;
        }
        let request = Request {
            view,
            ticket: Ticket::new(after_qpc),
        };
        if let Some(old) = bridge.current.replace(request.clone()) {
            old.ticket.retire();
        }
        if bridge.sender.send(Some(request)).is_err() {
            *slot = None;
        }
    });
}

fn worker(commands: Receiver<Option<Request>>) {
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        crate::logging::warn("[gpui] launcher material: WinRT unavailable, keeping solid");
        return;
    }
    let mut next = None;
    loop {
        let mut latest = match next.take() {
            Some(request) => Some(request),
            None => match commands.recv() {
                Ok(value) => value,
                Err(_) => break,
            },
        };
        while let Ok(newer) = commands.try_recv() {
            latest = newer;
        }
        let Some(mut request) = latest else { continue };
        let outcome = session(&commands, &mut request);
        request.ticket.retire();
        match outcome {
            Ok(value) => next = value,
            Err(error) => crate::logging::warn(&format!(
                "[gpui] launcher material unavailable, keeping solid: {error}"
            )),
        }
    }
    unsafe { RoUninitialize() };
}

fn owner_visible(hwnd: isize) -> bool {
    crate::overlay::gpui_host::owner_hwnd() == Some(hwnd)
        && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd as _) != 0 }
}

fn session(
    commands: &Receiver<Option<Request>>,
    request: &mut Request,
) -> Result<Option<Request>, String> {
    let view = request.view;
    if !request.ticket.current() || !owner_visible(view.hwnd) {
        return Ok(None);
    }
    let hwnd = HWND(view.hwnd as _);
    let gpu = Gpu::acquire(hwnd)?;
    let shader = glass_ps::GlassPs::new(&gpu.device, &gpu.context)?;
    let (w, h) = view.crop.panel;
    let presenter = Presenter::bind(&gpu.device, hwnd, w, h, false)?;
    // Do not begin a session if a hide arrived during slow GPU setup.
    if let Ok(next) = commands.try_recv() {
        return Ok(next);
    }
    if !request.ticket.current() || !owner_visible(view.hwnd) {
        return Ok(None);
    }
    let source = source::Capture::new(&gpu, view.monitor, view.crop.display, || true)
        .map_err(|e| format!("start: {e}"))?;
    let mut size = (w, h);
    let mut deadline = after(Duration::from_secs(2));
    loop {
        crossbeam_channel::select_biased! {
            recv(commands) -> next => {
                let Some(next) = next.ok().flatten() else { return Ok(None) };
                if (next.view.monitor, next.view.crop.display, next.view.hwnd)
                    != (view.monitor, view.crop.display, view.hwnd) {
                    return Ok(Some(next));
                }
                *request = next;
                deadline = after(Duration::from_secs(2));
            }
            recv(deadline) -> _ => return Err("no fresh frame".into()),
            recv(source.closed) -> _ => return Err("display closed".into()),
            recv(source.frames) -> event => {
                event.map_err(|_| "frame notification closed")?;
                let Some(frame) = source.acquire().map_err(|e| format!("frame: {e}"))? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| format!("timestamp: {e}"))?;
                if !owner_visible(view.hwnd) {
                    return Ok(None);
                }
                if !request.ticket.accepts(stamp.Duration) {
                    frame.Close().map_err(|e| format!("release: {e}"))?;
                    continue;
                }
                let current = request.view;
                if size != current.crop.panel {
                    size = current.crop.panel;
                    presenter.resize(size.0, size.1)?;
                }
                let texture = source.texture(&frame).map_err(|e| format!("surface: {e}"))?;
                render(&gpu, &presenter, &shader, current, &texture)?;
                drop(texture);
                frame.Close().map_err(|e| format!("release: {e}"))?;
                if !request.ticket.current() {
                    continue;
                }
                presenter.present()?;
                if !request.ticket.live() {
                    unsafe { presenter.dcomp.WaitForCommitCompletion() }
                        .map_err(|e| format!("commit: {e}"))?;
                    deadline = never();
                    if !request.ticket.acknowledge() {
                        continue;
                    }
                    crate::logging::info(&format!(
                        "[gpui] launcher material={:?} presented {}x{}px dpi={} lower-tree cursor=off",
                        current.background, size.0, size.1, current.dpi
                    ));
                }
            }
        }
    }
}

fn render(
    gpu: &Gpu,
    presenter: &Presenter,
    shader: &glass_ps::GlassPs,
    view: View,
    source: &ID3D11Texture2D,
) -> Result<(), String> {
    let look = launcher_look(view.background).ok_or("opaque style")?;
    draw_panel(gpu, presenter, shader, view.crop, view.dpi, CORNER_RADIUS, &look, source)
}

fn draw_panel(
    gpu: &Gpu,
    presenter: &Presenter,
    shader: &glass_ps::GlassPs,
    crop: Crop,
    dpi: u32,
    corner: f32,
    look: &glass_ps::Look,
    source: &ID3D11Texture2D,
) -> Result<(), String> {
    let (w, h) = crop.size();
    let region = D3D11_BOX {
        left: crop.left,
        top: crop.top,
        right: crop.left + w,
        bottom: crop.top + h,
        front: 0,
        back: 1,
    };
    let back: ID3D11Texture2D =
        unsafe { presenter.swapchain.GetBuffer(0) }.map_err(|e| format!("buffer: {e}"))?;
    let mut target = None;
    unsafe {
        gpu.device
            .CreateRenderTargetView(&back, None, Some(&mut target))
    }
    .map_err(|e| format!("target: {e}"))?;
    let draw = shader.draw(
        source,
        Some(&region),
        crop.size(),
        crop.panel,
        crop.panel,
        0,
        crop.pad,
        corner,
        dpi as f32 / 96.0,
        look,
        &target.ok_or("empty target")?,
    );
    shader.unbind();
    draw
}

fn launcher_look(background: PanelBackground) -> Option<glass_ps::Look> {
    match background {
        PanelBackground::Glass => Some(launcher_regular_glass()),
        PanelBackground::Acrylic => {
            let mut look = glass_ps::Look::acrylic([0.94, 0.94, 0.94, 0.63]);
            look.shadow[0] = 0.0; // same-HWND client, no outside shadow margin
            Some(look)
        }
        _ => None,
    }
}

/// Regular glass for a text-heavy launcher. Sharpen the already-bent edge
/// just enough to read as a lens, while scattering detail behind the text.
/// This is a launcher-only look over the same live source and shader.
fn launcher_regular_glass() -> glass_ps::Look {
    glass_ps::Look {
        depth: 1.65,
        bezel: 0.19,
        max_bezel: 20.0,
        // No full-panel magnification or RGB split: bend ends inside the rim.
        zoom: 1.0,
        dispersion: 0.0,
        blur: 5.6,
        saturate: 1.02,
        lum: 1.0,
        contrast: 0.97,
        rim: 0.29,
        rim_width: 0.72,
        shade: 0.025,
        light: -118.0,
        rim_frost: 0.58,
        // One neutral wash in the shader keeps the dark ink legible over
        // black; there is no second wash above the optical surface.
        tint: [0.94, 0.94, 0.94, 0.54],
        shadow: [0.0; 3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::gpui_theme::{Theme, ThemeMode};

    #[test]
    fn regular_glass_has_a_soft_body_and_a_narrow_directional_lens() {
        assert!(launcher_look(PanelBackground::Black).is_none());
        assert!(launcher_look(PanelBackground::White).is_none());
        let lens = launcher_look(PanelBackground::Glass).unwrap();
        let clear = glass_ps::Look::clear(lens.tint);
        let frost = launcher_look(PanelBackground::Acrylic).unwrap();

        assert_eq!(lens.zoom, 1.0, "the center does not magnify");
        assert_eq!(lens.dispersion, 0.0, "no color fringe at the edge");
        assert!(lens.depth > 0.0 && lens.depth < clear.depth);
        assert!(lens.bezel < clear.bezel && lens.max_bezel <= 20.0);
        assert!(lens.blur > clear.blur && frost.blur >= 3.0 * lens.blur);
        assert!(lens.rim_frost > clear.rim_frost && lens.rim_frost < 1.0);
        assert!(lens.rim > 0.0 && lens.light > -180.0 && lens.light < -90.0);
        assert_eq!(lens.shadow, [0.0; 3]);

        assert_eq!(frost.tint, [0.94, 0.94, 0.94, 0.63]);
        assert_eq!(frost.depth, 0.0);
        assert_eq!(frost.zoom, 1.0);
        assert_eq!(frost.dispersion, 0.0);
        assert_eq!(frost.blur, glass_ps::ACRYLIC_BLUR);
        assert_eq!(frost.rim, 0.0);
        assert_eq!(frost.rim_frost, 1.0, "acrylic frosts evenly to the edge");
    }

    #[test]
    fn neutral_materials_keep_even_faint_ink_legible_on_black() {
        let ink = Theme::for_mode(ThemeMode::Light).with_glass_ink(1.0);
        // The sRGB-to-linear conversion crosses its toe for pure black ink.
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        for mode in [PanelBackground::Glass, PanelBackground::Acrylic] {
            let look = launcher_look(mode).unwrap();
            let [wash, g, b, alpha] = look.tint;
            assert_eq!([wash, wash], [g, b]);
            // PSGlass grades the encoded sample before tinting. Mirror its
            // neutral body math, then pessimistically subtract all edge shade.
            let body = |sample: f32| {
                let graded = (sample * look.lum * look.contrast + 0.5 * (1.0 - look.contrast))
                    .clamp(0.0, 1.0);
                wash * alpha + graded * (1.0 - alpha)
            };
            assert!(body(0.5) > 0.72);
            assert!(body(1.0) - body(0.0) > 0.35);
            for color in [ink.text, ink.text_dim, ink.text_faint] {
                let darkest = linear(body(0.0) * (1.0 - look.shade));
                let ink = linear(color.r.max(color.g).max(color.b));
                let contrast = (darkest + 0.05) / (ink + 0.05);
                assert!(contrast >= 4.5, "{mode:?} contrast: {contrast:.2}:1");
            }
        }
    }
}
