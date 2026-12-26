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

/// Split a sheet into DirectComposition rounded rectangles. An ordinary sheet
/// is one primitive; a Dock union sheet is coalesced row bands of its exact
/// silhouette so the Acrylic frost follows the same concave join as Glass.
fn clip_rects(sheet: crate::overlay::gpui_acrylic::Sheet, dpi: u32) -> Vec<(i32, i32, i32, i32, f32)> {
    use crate::overlay::dock_shape::{SheetShape, union_right_edge};
    let scale = dpi as f32 / 96.;
    let radius = (sheet.radius_dip as f32 * scale).min(sheet.w.min(sheet.h) as f32 / 2.);
    let SheetShape::DockUnion {
        menu_w,
        strip_w,
        strip_h,
        box_x,
        box_y,
        box_w,
        box_h,
    } = sheet.shape
    else {
        return vec![(sheet.x, sheet.y, sheet.w, sheet.h, radius)];
    };
    if box_w > 0 {
        // Strip + morphing box: coalesced scanline spans of the offset SDF
        // keep the frost off the gap between strip and pill.
        use crate::overlay::dock_shape::union_sdf_offset;
        let sdf = |x: f32, y: f32| {
            union_sdf_offset(
                x, y, sheet.w as f32, sheet.h as f32, radius,
                strip_w as f32, strip_h as f32, box_x as f32, box_y as f32, box_w as f32, box_h as f32,
            )
        };
        let mut out: Vec<(i32, i32, i32, i32, f32)> = Vec::new();
        let mut run: Option<(Vec<(i32, i32)>, i32)> = None;
        for y in 0..sheet.h {
            let yc = y as f32 + 0.5;
            let mut spans: Vec<(i32, i32)> = Vec::new();
            let mut x = 0;
            while x < sheet.w {
                if sdf(x as f32 + 0.5, yc) < 0.0 {
                    let left = x;
                    while x < sheet.w && sdf(x as f32 + 0.5, yc) < 0.0 {
                        x += 1;
                    }
                    spans.push((left, x));
                } else {
                    x += 1;
                }
            }
            match &run {
                Some((held, first)) if *held == spans => {
                    let _ = first;
                }
                Some((held, first)) => {
                    for &(l, r) in held {
                        out.push((sheet.x + l, sheet.y + first, r - l, y - first, 0.));
                    }
                    run = Some((spans, y));
                }
                None => run = Some((spans, y)),
            }
        }
        if let Some((held, first)) = run {
            for (l, r) in held {
                out.push((sheet.x + l, sheet.y + first, r - l, sheet.h - first, 0.));
            }
        }
        return out;
    }
    let (w, h) = (sheet.w as f32, sheet.h as f32);
    let (menu_w, strip_w, strip_h) = (menu_w as f32, strip_w as f32, strip_h as f32);
    let mut out: Vec<(i32, i32, i32, i32, f32)> = Vec::new();
    let mut run: Option<(i32, i32, i32)> = None; // (left, right, first_y)
    for y in 0..sheet.h {
        let yc = y as f32 + 0.5;
        let right = (union_right_edge(yc, w, h, radius, menu_w, strip_w, strip_h) + 0.5)
            .ceil()
            .clamp(0., w) as i32;
        let left = (sheet.w - right).max(0);
        match run {
            Some((l, r, first)) if l == left && r == right => {
                let _ = first;
            }
            Some((l, r, first)) => {
                if r > l {
                    out.push((sheet.x + l, sheet.y + first, r - l, y - first, 0.));
                }
                run = Some((left, right, y));
            }
            None => run = Some((left, right, y)),
        }
    }
    if let Some((l, r, first)) = run {
        if r > l {
            out.push((sheet.x + l, sheet.y + first, r - l, sheet.h - first, 0.));
        }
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
