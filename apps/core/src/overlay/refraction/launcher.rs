//! Opt-in native launcher material. GPUI 0.2.2 binds the top DirectComposition
//! tree. The lower tree on the *same* excluded HWND holds the optical surface:
//! no sibling to align, cloak, focus, clip or independently exclude.
//!
//! The UI sends measured geometry and polls one acknowledgement on its existing
//! mirror tick. It never waits for a frame. An old size, even A -> B -> A, and
//! a previous show each own different readiness flags. Opaque until proven.
mod gate;
mod geometry;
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
    light: bool,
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
    light: bool,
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
        light,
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
    let source = source::Capture::new(&gpu, view).map_err(|e| format!("start: {e}"))?;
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
    let crop = view.crop;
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
    let look = launcher_look(view.background, view.light).ok_or("opaque style")?;
    let draw = shader.draw(
        source,
        Some(&region),
        crop.size(),
        crop.panel,
        crop.panel,
        0,
        crop.pad,
        CORNER_RADIUS,
        view.dpi as f32 / 96.0,
        &look,
        &target.ok_or("empty target")?,
    );
    shader.unbind();
    draw
}

fn launcher_look(background: PanelBackground, light: bool) -> Option<glass_ps::Look> {
    // The label palette is the user's GPUI theme, not a sample of desktop
    // contents. Keep text readable even when the desktop is the opposite.
    // A near-black wash at 65–76% hid too much of a mid-tone backdrop,
    // especially in Acrylic. Preserve more of the actual scene and lift the
    // dark wash without exceeding the white-ink contrast ceiling.
    let mut look = match (background, light) {
        (PanelBackground::Glass, false) => glass_ps::Look::clear([0.10, 0.10, 0.10, 0.60]),
        (PanelBackground::Acrylic, false) => glass_ps::Look::acrylic([0.16, 0.16, 0.16, 0.70]),
        (PanelBackground::Glass, true) => glass_ps::Look::clear([0.98, 0.98, 0.98, 0.65]),
        (PanelBackground::Acrylic, true) => glass_ps::Look::acrylic([0.98, 0.98, 0.98, 0.76]),
        _ => return None,
    };
    look.shadow[0] = 0.0; // same-HWND client, no outside shadow margin
    Some(look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_materials_retain_more_backdrop_than_the_original_wash() {
        for (background, old_alpha) in [
            (PanelBackground::Glass, 0.65),
            (PanelBackground::Acrylic, 0.76),
        ] {
            let [wash, _, _, alpha] = launcher_look(background, false).unwrap().tint;
            assert!(alpha < old_alpha);
            for backdrop in [0.25, 0.5, 0.75] {
                let original = 0.04 * old_alpha + backdrop * (1.0 - old_alpha);
                let new = wash * alpha + backdrop * (1.0 - alpha);
                assert!(new - original > 0.045);
            }
        }
    }

    #[test]
    fn optical_and_frosted_modes_keep_distinct_optics_and_legible_tint() {
        for light in [false, true] {
            assert!(launcher_look(PanelBackground::Black, light).is_none());
            assert!(launcher_look(PanelBackground::White, light).is_none());
            let lens = launcher_look(PanelBackground::Glass, light).unwrap();
            let frost = launcher_look(PanelBackground::Acrylic, light).unwrap();
            assert!(lens.depth > 0. && lens.zoom > 1. && lens.dispersion > 0.);
            assert!(frost.depth == 0. && frost.zoom == 1. && frost.dispersion == 0.);
            assert!(frost.blur > 4. * lens.blur);
            // Worst neutral backdrop under the body, away from the optical rim.
            // The live foreground uses maximum ink, white on dark and vice versa.
            for [wash, _, _, alpha] in [lens.tint, frost.tint] {
                assert!(alpha < 0.9); // never substitute a solid
                let value = wash * alpha + if light { 0. } else { 1. - alpha };
                let luminance = ((value + 0.055) / 1.055).powf(2.4);
                let contrast = if light {
                    (luminance + 0.05) / 0.05
                } else {
                    1.05 / (luminance + 0.05)
                };
                assert!(contrast >= 4.5);
            }
        }
    }
}
