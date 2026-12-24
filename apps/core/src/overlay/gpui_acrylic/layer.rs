//! One lower composition tree on the existing GPUI HWND. Windows clips the
//! material before the top tree draws any content; no sibling or frame extension.
use super::{Geometry, frost};
use std::{cell::RefCell, time::{Duration, Instant}};
use windows::{
    System::{DispatcherQueue, DispatcherQueueController},
    UI::Composition::{
        CompositionEffectFactoryLoadStatus, CompositionEffectFactory, Compositor,
        Desktop::DesktopWindowTarget,
    },
    Win32::{
        Foundation::{E_FAIL, HWND},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::WinRT::{
            Composition::ICompositorDesktopInterop, CreateDispatcherQueueController,
            DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
        },
    },
    core::{Interface, Result},
};
use windows_future::{AsyncStatus, IAsyncAction};
use windows_numerics::Vector2;

thread_local! {
    static QUEUE: RefCell<Option<DispatcherQueueController>> = const { RefCell::new(None) };
}
fn ensure_queue() -> Result<()> {
    if DispatcherQueue::GetForCurrentThread().is_ok() {
        return Ok(());
    }
    QUEUE.with_borrow_mut(|owner| {
        if owner.is_none() {
            *owner = Some(unsafe { CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as _,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })? });
        }
        Ok(())
    })
}

pub(super) struct Layer {
    target: DesktopWindowTarget,
    c: Compositor,
    pending: Option<(Instant, CompositionEffectFactory, IAsyncAction)>,
    pub(super) raw: isize,
}

impl Layer {
    pub(super) fn new(raw: isize) -> Result<Self> {
        ensure_queue()?;
        let hwnd = HWND(raw as _);
        let enabled = 1_i32;
        unsafe { DwmSetWindowAttribute(
            hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, (&raw const enabled).cast(), 4,
        )? };
        let c = Compositor::new()?;
        // GPUI owns the topmost DComp target. Glass and Acrylic on the
        // launcher serialize ownership of the other target.
        let target = unsafe { c.cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, false)? };
        Ok(Self { target, c, pending: None, raw })
    }

    pub(super) fn place(&mut self, layout: Geometry) -> Result<()> {
        let (w, h) = layout.size();
        let root = self.c.CreateContainerVisual()?;
        let size = Vector2 { X: w as f32, Y: h as f32 };
        root.SetSize(size)?;
        let children = root.Children()?;
        let input = self.c.CreateHostBackdropBrush()?;
        let (factory, brush) = frost::create(&self.c, &input, layout.dpi())?;
        for sheet in layout.sheets() {
            // Keep the host sampling origin fixed. Offset the clip geometry,
            // not the brush or its visual. Host backdrops reject transforms.
            for (x, y, w, h, radius) in clip_rects(sheet, layout.dpi()) {
                let shape = self.c.CreateRoundedRectangleGeometry()?;
                shape.SetOffset(Vector2 { X: x as _, Y: y as _ })?;
                shape.SetSize(Vector2 { X: w as _, Y: h as _ })?;
                let radius = radius.min(w.min(h) as f32 / 2.);
                shape.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
                let vis = self.c.CreateSpriteVisual()?;
                vis.SetSize(size)?;
                let clip = self.c.CreateGeometricClip()?;
                clip.SetGeometry(&shape)?;
                vis.SetClip(&clip)?;
                vis.SetBrush(&brush)?;
                children.InsertAtTop(&vis)?;
            }
        }
        self.target.SetRoot(&root)?;
        self.pending = Some((Instant::now(), factory, self.c.RequestCommitAsync()?));
        Ok(())
    }

    pub(super) fn ready(&mut self) -> Result<bool> {
        let Some((started, factory, commit)) = &self.pending else { return Ok(true) };
        match (factory.LoadStatus()?, commit.Status()?) {
            (CompositionEffectFactoryLoadStatus::Success, AsyncStatus::Completed) => {
                commit.GetResults()?;
                self.pending = None;
                Ok(true)
            }
            (CompositionEffectFactoryLoadStatus::Pending | CompositionEffectFactoryLoadStatus::Success, AsyncStatus::Started | AsyncStatus::Completed)
                if started.elapsed() < Duration::from_millis(500) => Ok(false),
            _ => Err(E_FAIL.into()),
        }
    }
}

/// Split a sheet into DirectComposition rounded rectangles. A Dock union
/// sheet is a strip, a menu, and row slices for the two concave fillets; this
/// keeps the Acrylic frost off the exterior while Glass/GPUI use the exact SDF.
fn clip_rects(sheet: crate::overlay::gpui_acrylic::Sheet, dpi: u32) -> Vec<(i32, i32, i32, i32, f32)> {
    use crate::overlay::dock_shape::SheetShape;
    let scale = dpi as f32 / 96.;
    let radius = (sheet.radius_dip as f32 * scale).min(sheet.w.min(sheet.h) as f32 / 2.);
    let SheetShape::DockUnion { menu_w, strip_w, strip_h } = sheet.shape else {
        return vec![(sheet.x, sheet.y, sheet.w, sheet.h, radius)];
    };
    let menu_w = (menu_w as i32).clamp(0, sheet.w);
    let strip_w = (strip_w as i32).clamp(0, sheet.w);
    let strip_h = (strip_h as i32).clamp(0, sheet.h);
    let menu_h = sheet.h - strip_h;
    let menu_x = sheet.x + (sheet.w - menu_w) / 2;
    let strip_x = sheet.x + (sheet.w - strip_w) / 2;
    let strip_y = sheet.y + menu_h;
    let mut out = vec![(strip_x, strip_y, strip_w, strip_h, radius)];
    if strip_w >= menu_w {
        out.push((menu_x, sheet.y, menu_w, menu_h, radius));
        let square_top = sheet.y + radius.ceil() as i32;
        let square_h = (sheet.y + menu_h - square_top).max(0);
        if square_h > 0 {
            out.push((menu_x, square_top, menu_w, square_h, 0.));
        }
    } else {
        out.push((menu_x, sheet.y, menu_w, menu_h, radius));
    }
    let diff = (strip_w - menu_w).abs() as f32;
    let f = radius.min(diff * 0.5);
    if f <= 0.5 {
        return out;
    }
    let joint = sheet.y + menu_h;
    let center_x = sheet.x as f32 + sheet.w as f32 * 0.5;
    let (corner, cy) = if strip_w > menu_w {
        ((menu_x + menu_w) as f32, joint as f32 - f)
    } else {
        ((strip_x + strip_w) as f32, joint as f32 + f)
    };
    let top = cy.min(joint as f32);
    let bottom = cy.max(joint as f32);
    // Build the right-side interval properly in sheet coordinates.
    let mut y = top.floor() as i32;
    let y_end = bottom.ceil() as i32;
    while y < y_end {
        let yc = y as f32 + 0.5;
        if yc >= top && yc < bottom {
            let dy = yc - cy;
            let dx = (f * f - dy * dy).max(0.).sqrt();
            let cx = corner + f;
            let left = corner;
            let right = (cx - dx).min(corner + f);
            if right > left + 0.05 {
                let l = left.floor() as i32;
                let r = right.ceil() as i32;
                out.push((l, y, (r - l).max(1), 1, 0.));
                let ml = (2.0 * center_x - r as f32).ceil() as i32;
                let mr = (2.0 * center_x - l as f32).floor() as i32;
                if mr > ml {
                    out.push((ml, y, mr - ml, 1, 0.));
                }
            }
        }
        y += 1;
    }
    out
}

#[cfg(test)]
mod gpui_overlay_compositor_tests {
    use super::*;
    use crate::overlay::gpui_acrylic::Sheet;
    use windows::Win32::{UI::WindowsAndMessaging as wm, Graphics::DirectComposition::*};
    use windows::core::w;

    #[test]
    fn hidden_overlay_can_rebind_its_clip_without_a_second_hwnd_or_frame() {
        // Use only a hidden app-owned HWND. No pixels, focus, shell state, or
        // user policy are sampled or changed. VM composition may be missing;
        // in that case the prerequisite check documents the solid fallback.
        std::thread::spawn(|| {
            use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
            unsafe { RoInitialize(RO_INIT_SINGLETHREADED) }.unwrap();
            {
                let hwnd = unsafe {
                    wm::CreateWindowExW(wm::WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), None,
                        wm::WS_POPUP, 0, 0, 760, 60, None, None, None, None).unwrap()
                };
                if crate::overlay::bar::native::acrylic_allowed(hwnd.0 as _) {
                    let top: IDCompositionDevice = unsafe { DCompositionCreateDevice2(None) }.unwrap();
                    let foreground = unsafe { top.CreateTargetForHwnd(hwnd, true) }.unwrap();
                    let visual = unsafe { top.CreateVisual() }.unwrap();
                    unsafe { foreground.SetRoot(&visual) }.unwrap();
                    unsafe { top.Commit() }.unwrap();
                    let mut lower = Layer::new(hwnd.0 as _).unwrap();
                    // Representative compact, results, and taller All Apps
                    // clips, before contracting on the same hidden HWND.
                    for h in [64, 445, 561, 64] {
                        unsafe {
                            wm::SetWindowPos(hwnd, None, 0, 0, 760, h,
                                wm::SWP_NOMOVE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE).unwrap()
                        };
                        let full = Sheet { x: 0, y: 0, w: 760, h, radius_dip: 16, shape: crate::overlay::dock_shape::SheetShape::Rounded };
                        let geometry = Geometry::new(760, h, 96, full, None).unwrap();
                        lower.place(geometry).unwrap();
                        assert!(!unsafe { wm::IsWindowVisible(hwnd) }.as_bool());
                    }
                    drop(lower);
                    // Removing Nex's material leaves GPUI's top slot usable.
                    unsafe { foreground.SetRoot(&visual) }.unwrap();
                    unsafe { top.Commit() }.unwrap();
                } else {
                    eprintln!("Windows composition or system transparency unavailable on this runner");
                }
                unsafe { wm::DestroyWindow(hwnd) }.unwrap();
            }
            unsafe { RoUninitialize() };
        }).join().unwrap();
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        // COM target identity, not a naked HWND. Drop cannot clear another
        // view's target even if Windows immediately recycles the handle.
        if let Some((_, _, pending)) = self.pending.take() {
            let _ = pending.Cancel();
        }
        let _ = self.target.Close();
    }
}
