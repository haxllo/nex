//! Interactive, test-only fixture. No Nex UI, shell registration, injected input,
//! desktop export, or changes to capture policy on any window except our two
//! temporary foreground layers. All handles and thread settings are scoped.
use super::{
    gpu::Probe,
    source::{self, Source},
    *,
};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, WinRT::*},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{Error, PCWSTR, Result, w},
};

const CLASS: PCWSTR = w!("NexSyntheticAppBarProbe");
unsafe extern "system" fn layer_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}
struct Class(HINSTANCE);
impl Drop for Class {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(CLASS, Some(self.0));
        }
    }
}
struct Layer(HWND);
impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

impl Layer {
    fn new(class: &Class, (x, y, w, h): (u32, u32, u32, u32)) -> Result<Self> {
        let layer = Self(unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS,
                None,
                WS_POPUP,
                x as i32,
                y as i32,
                w as i32,
                h as i32,
                None,
                None,
                Some(class.0),
                None,
            )?
        });
        unsafe {
            SetWindowPos(
                layer.0,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            )?;
            let _ = UpdateWindow(layer.0);
        }
        Ok(layer)
    }

    fn exclude(&self, excluded: bool) -> Result<()> {
        let value = if excluded {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // GetWindowDisplayAffinity is only documented for layered windows.
        // A successful set is required, but only the observed markers count.
        unsafe { SetWindowDisplayAffinity(self.0, value) }
    }

    // Paint the generated backing image OR one of the two independent
    // synthetic foreground HWNDs. The witness is never covered or excluded.
    fn draw(&self, layout: Layout, front: Option<u32>, seed: u32) -> Result<()> {
        let dc = unsafe { GetDC(Some(self.0)) };
        if dc.0.is_null() {
            return Err(E_FAIL.into());
        }
        let fill = |x, y, right, bottom, [r, g, b]: [u8; 3]| unsafe {
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, COLORREF(u32::from_le_bytes([r, g, b, 0])));
            FillRect(
                dc,
                &RECT {
                    left: x,
                    top: y,
                    right,
                    bottom,
                },
                brush,
            ) != 0
        };
        let mut ok = true;
        if front.is_none() {
            ok &= fill(
                0,
                0,
                layout.width as i32,
                layout.height as i32,
                [42, 42, 42],
            );
        }
        for row in 0..=WITNESS {
            if front.is_some_and(|selected| selected != row) {
                continue;
            }
            let (mut x, mut y, w, h) = layout.row(row);
            if front.is_some() {
                x = 0;
                y = 0;
            }
            for col in 0..COLS {
                ok &= fill(
                    (x + col * w / COLS) as i32,
                    y as i32,
                    (x + (col + 1) * w / COLS) as i32,
                    (y + h) as i32,
                    colour(row, col, seed),
                );
            }
        }
        unsafe {
            let _ = ReleaseDC(Some(self.0), dc);
            GdiFlush().ok()?;
        }
        if !ok {
            return Err(E_FAIL.into());
        }
        Ok(())
    }
}

fn check_display(monitor: HMONITOR) -> Result<Layout> {
    unsafe {
        if GetSystemMetrics(SM_CMONITORS) != 1
            || GetSystemMetrics(SM_REMOTESESSION) != 0
            || MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTONULL) != monitor
        {
            return Err(E_NOTIMPL.into());
        }
        Layout::new(
            GetSystemMetrics(SM_CXSCREEN) as u32,
            GetSystemMetrics(SM_CYSCREEN) as u32,
            GetDpiForSystem(),
        )
        .ok_or_else(|| E_FAIL.into())
    }
}

fn experiment(
    class: &Class,
    monitor: HMONITOR,
    probe: &Probe,
    start: impl FnOnce(Layout) -> Result<Source>,
) -> Result<bool> {
    let layout = check_display(monitor)?;
    let background = Layer::new(class, (0, 0, layout.width, layout.height))?;
    background.draw(layout, None, PHASES - 1)?;
    let strip = Layer::new(class, layout.row(0))?;
    let popup = Layer::new(class, layout.row(POPUP))?;
    strip.draw(layout, Some(0), FRONT)?;
    popup.draw(layout, Some(POPUP), FRONT)?;
    let verify = || -> Result<()> {
        let now = check_display(monitor)?;
        if (now.width, now.height, now.band) != (layout.width, layout.height, layout.band) {
            return Err(E_FAIL.into());
        }
        for (row, target) in [(0, strip.0), (POPUP, popup.0), (WITNESS, background.0)] {
            for col in 0..COLS {
                let (x, y) = layout.probe(row, col);
                if unsafe {
                    WindowFromPoint(POINT {
                        x: x as i32,
                        y: y as i32,
                    })
                } != target
                {
                    return Err(E_FAIL.into());
                }
            }
        }
        Ok(())
    };
    unsafe { DwmFlush()? };
    verify()?;
    let source = start(layout)?; // dropped before the masks or the backing window
    let mut verified = true;
    for phase in 0..PHASES {
        let excluded = matches!(phase, 1 | 2);
        strip.exclude(excluded)?;
        popup.exclude(excluded)?;
        unsafe { DwmFlush()? };
        background.draw(layout, None, phase)?;
        unsafe { DwmFlush()? };
        let deadline = Instant::now() + Duration::from_millis(900);
        let observed = loop {
            if Instant::now() >= deadline {
                return Err(ERROR_TIMEOUT.to_hresult().into());
            }
            let mut msg = MSG::default();
            unsafe {
                for _ in 0..32 {
                    if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        break;
                    }
                    if msg.message == WM_QUIT || msg.message == WM_DISPLAYCHANGE {
                        return Err(E_ABORT.into());
                    }
                    DispatchMessageW(&msg);
                }
            }
            verify()?;
            if let Some(word) = source.sample(probe, layout)?
                && let Some(observed) = Observation::decode(phase, word)
            {
                verify()?;
                break observed;
            }
            std::thread::sleep(Duration::from_millis(8));
        };
        eprintln!(
            "phase {phase}: strip={:?} popup={:?}",
            observed.strip, observed.popup
        );
        verified &= observed == Observation::expected(phase);
    }
    Ok(verified)
}

fn compare() -> Result<()> {
    let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTONULL) };
    check_display(monitor)?;
    let (adapter, output) = source::output_for(monitor)?;
    let probe = Probe::new(Some(&adapter))?;
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(layer_proc),
        hInstance: instance,
        lpszClassName: CLASS,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err(E_FAIL.into());
    }
    let class = Class(instance);
    let mut candidates = 0;
    for backend in ["DXGI", "WGC"] {
        eprintln!("{backend}:");
        let result = experiment(&class, monitor, &probe, |layout| {
            if backend == "DXGI" {
                Source::duplication(&probe, &output)
            } else {
                Source::capture(&probe, monitor, layout)
            }
        });
        match result {
            Ok(true) => {
                candidates += 1;
                eprintln!("candidate on this fixture only");
            }
            Ok(false) => eprintln!("rejected: foreground, black or mismatched probes"),
            Err(e) => eprintln!("inconclusive: HRESULT {:#010x}", e.code().0),
        }
    }
    if candidates == 0 {
        return Err(Error::new(E_FAIL, "no candidate on this fixture"));
    }
    Ok(())
}

pub(super) fn calibrate() -> Result<()> {
    unsafe {
        if MessageBoxW(
            None,
            w!(
                "Use only a blank, disposable Windows account or VM with one local display. This test briefly captures the whole monitor with DXGI and Windows Graphics Capture. Only generated pattern verdicts are printed. No images are saved.\n\nAllow this one test now?"
            ),
            w!("Nex AppBar diagnostic: monitor capture"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) != IDYES
        {
            return Err(E_ABORT.into());
        }
        RoInitialize(RO_INIT_MULTITHREADED)?;
        let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let result = if old.0.is_null() {
            Err(E_FAIL.into())
        } else {
            let result = compare();
            SetThreadDpiAwarenessContext(old);
            result
        };
        RoUninitialize();
        result
    }
}
