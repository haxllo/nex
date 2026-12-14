//! Opt-in native launcher and resting Dock material. GPUI 0.2.2 binds the top DirectComposition
//! tree. The lower tree on the *same* excluded HWND holds the optical surface:
//! no sibling to align, cloak, focus, clip or independently exclude.
//!
//! The UI sends measured geometry and polls one acknowledgement on its existing
//! mirror tick. It never waits for a frame. An old size, even A -> B -> A, and
//! a previous show each own different readiness flags. Opaque until proven.
pub(crate) mod dock;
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
    dock: Option<dock::Owner>,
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
    BRIDGE.with_borrow_mut(stop_slot);
}

fn stop_slot(slot: &mut Option<Bridge>) {
    if let Some(bridge) = slot
        && let Some(request) = bridge.current.take()
    {
        request.ticket.retire();
        let _ = bridge.sender.send(None);
    }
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
        dock: None,
        hwnd,
        monitor,
        crop,
        dpi,
        background,
    };
    BRIDGE.with_borrow_mut(|slot| submit_slot(slot, view, after_qpc));
}

fn submit_slot(slot: &mut Option<Bridge>, view: View, after_qpc: i64) {
    if slot.is_none() {
        let (sender, commands) = unbounded();
        if std::thread::Builder::new()
            .name(format!("gpui-{}-material", view.name()))
            .spawn(move || worker(commands))
            .is_err()
        {
            crate::logging::warn("[gpui] material: no worker, keeping solid");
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
}

fn worker(commands: Receiver<Option<Request>>) {
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        crate::logging::warn("[gpui] material: WinRT unavailable, keeping solid");
        if let Ok(Some(request)) = commands.recv() {
            request.ticket.retire();
            request.view.notify_owner();
        }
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
        request.view.notify_owner();
        match outcome {
            Ok(value) => next = value,
            Err(error) => crate::logging::warn(&format!(
                "[gpui] {} material unavailable, keeping solid: {error}", request.view.name()
            )),
        }
    }
    unsafe { RoUninitialize() };
}

impl View {
    fn name(self) -> &'static str {
        if self.dock.is_some() { "dock" } else { "launcher" }
    }

    fn notify_owner(self) {
        if self.dock.is_some() {
            crate::overlay::gpui_host::native_dock::wake_if_open();
        }
    }

    fn owner_visible(self) -> bool {
        if let Some(owner) = self.dock {
            return owner.measure() == Some(self);
        }
        crate::overlay::gpui_host::owner_hwnd() == Some(self.hwnd)
            && unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd as _) != 0
            }
    }
}

fn session(
    commands: &Receiver<Option<Request>>,
    request: &mut Request,
) -> Result<Option<Request>, String> {
    let view = request.view;
    if !request.ticket.current() || !request.view.owner_visible() {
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
    if !request.ticket.current() || !request.view.owner_visible() {
        return Ok(None);
    }
    let Some(source) = source::Capture::new(&gpu, view, &request.ticket)
        .map_err(|e| format!("start: {e}"))?
    else {
        return Ok(None);
    };
    // A static desktop need not deliver a new frame after a hide or a
    // lost owner. Keep a bounded recheck only for the visible Dock.
    let owner_check = if view.dock.is_some() {
        crossbeam_channel::tick(Duration::from_millis(250))
    } else {
        never()
    };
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
            recv(owner_check) -> _ => {
                if !request.ticket.current() || !request.view.owner_visible() {
                    return Ok(None);
                }
            }
            recv(deadline) -> _ => return Err("no fresh frame".into()),
            recv(source.closed) -> _ => return Err("display closed".into()),
            recv(source.frames) -> event => {
                event.map_err(|_| "frame notification closed")?;
                let Some(frame) = source.acquire().map_err(|e| format!("frame: {e}"))? else { continue };
                let stamp = frame.SystemRelativeTime().map_err(|e| format!("timestamp: {e}"))?;
                if !request.view.owner_visible() {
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
                if current.dock.is_some_and(|owner| !owner.active()) {
                    return Ok(None);
                }
                presenter.present()?;
                if !request.ticket.live() {
                    unsafe { presenter.dcomp.WaitForCommitCompletion() }
                        .map_err(|e| format!("commit: {e}"))?;
                    deadline = never();
                    if !request.ticket.acknowledge() {
                        continue;
                    }
                    current.notify_owner();
                    crate::logging::info(&format!(
                        "[gpui] {} material={:?} presented {}x{}px dpi={} lower-tree cursor=off",
                        current.name(), current.background, size.0, size.1, current.dpi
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
    let look = launcher_look(view.background).ok_or("opaque style")?;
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

fn launcher_look(background: PanelBackground) -> Option<glass_ps::Look> {
    // Dark ink lets the material lift dark pixels instead of darkening the
    // entire scene for white ink. The neutral wash keeps a readable floor
    // on black while allowing the real backdrop to color and move the sheet.
    let mut look = match background {
        PanelBackground::Glass => glass_ps::Look::clear([0.94, 0.94, 0.94, 0.56]),
        PanelBackground::Acrylic => glass_ps::Look::acrylic([0.94, 0.94, 0.94, 0.63]),
        _ => return None,
    };
    look.shadow[0] = 0.0; // same-HWND client, no outside shadow margin
    Some(look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_neutral_materials_brighten_midtones_and_keep_dark_ink_legible() {
        assert!(launcher_look(PanelBackground::Black).is_none());
        assert!(launcher_look(PanelBackground::White).is_none());
        let lens = launcher_look(PanelBackground::Glass).unwrap();
        let frost = launcher_look(PanelBackground::Acrylic).unwrap();
        assert!(lens.depth > 0. && lens.zoom > 1. && lens.dispersion > 0.);
        assert!(frost.depth == 0. && frost.zoom == 1. && frost.dispersion == 0.);
        assert!(frost.blur > 4. * lens.blur);
        for [wash, _, _, alpha] in [lens.tint, frost.tint] {
            let output = |sample| wash * alpha + sample * (1. - alpha);
            assert!(output(0.5) > 0.73);
            assert!(output(1.) - output(0.) > 0.35);
            // The darkest possible body sample still reads with black ink.
            let lum = ((output(0.) + 0.055) / 1.055_f32).powf(2.4);
            assert!((lum + 0.05) / 0.05 >= 4.5);
        }
    }
}
