//! WebView-only compatibility build. This module, including the page and
//! its browser transport, is not compiled into a GPUI-enabled AppBar.
use super::presentation::BarPresentation;
use super::*;
use crate::overlay::{
    host::{DISABLE_NATIVE_CONTEXT_MENU, WEBVIEW_BROWSER_ARGS},
    refraction::PanelMaterial,
};
use std::sync::mpsc::{Receiver, TryRecvError};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, HWND_TOPMOST, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SetWindowPos,
};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

/// Room below the strip for the popups, in device-independent pixels.
///
/// The window is taller than the space the shell reserves, and the region decides
/// what is clickable: a 30 px window clips its own children, so a popup drawn
/// inside it was cut off at the strip's bottom edge. The AppBar reservation still
/// asks for the strip alone - the taller window is ours, not the shell's - and the
/// region is trimmed back to the strip the moment the menu closes, so an app's
/// title bar underneath cannot lose a click to invisible window space.
///
/// 420 rather than the old 300: the Control Center with its toggles, brightness,
/// focus row, adapter list, device list and footer came to more than 300 and was
/// clipped by the window. The extra room is transparent and outside the region
/// when nothing is open, so it costs no clicks and no pixels.
pub const BAR_MENU_AREA_DIP: i32 = 420;

/// How often a command is read while the pointer is on the strip.
///
/// A click is answered by reading a value back out of the page, and that read used
/// to happen once per second - so the bar answered a click up to a second late
/// while the hotkey, which sends an event, answered at once. The pointer being on
/// the strip is the only thing a command can come from, so that is when the read
/// runs: 50 ms, three frames, which is under the eye's notice, and not a
/// wake-up per second when nobody is near it. It used to be 16 ms, one
/// `evaluate_script` per frame with no wait for the last one to answer - a
/// queue of script calls is not a faster click, it is a busier strip.
const HOVER_POLL_MS: u64 = 50;

/// The material the strip's pane draws for a panel background.
///
/// One mapping, used by both the bar thread (to tell the worker) and the page
/// (as `data-bar-material`), so the two cannot disagree about what "black" means.
pub fn bar_panel_material(background: crate::config::PanelBackground) -> PanelMaterial {
    use crate::config::PanelBackground as B;
    match background {
        B::Glass => PanelMaterial::Lens,
        B::Acrylic => PanelMaterial::Acrylic,
        B::Black | B::White => PanelMaterial::Opaque,
    }
}

/// The strip's palette, as the page needs it.
///
/// The page does not re-derive any of this: it paints what it is given. Two
/// decisions live here instead, next to the panel's, because they are the same
/// decisions and a second implementation in JavaScript would drift.
///
/// * `panel_background` wins over light/dark. An opaque black panel sends
///   `theme: "light"` with a `#121212` surface: the theme attribute is still
///   there for the radii, the focus ring and the motion, but the strip is black.
/// * The foreground follows the *surface*, not the theme, for the same reason.
///   White opaque mode under a dark theme is a white strip with dark text, or the
///   text is illegible on it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BarTheme {
    /// `glass`, `acrylic` or `opaque` - what `bar.css` hangs its rim on.
    pub material: &'static str,
    /// `dark` or `light` - the token set around the strip.
    pub theme: &'static str,
    #[serde(rename = "popupTheme")]
    pub popup_theme: &'static str,
    /// CSS colour for `--bar-surface`.
    pub surface: String,
    /// CSS colour for `--bar-foreground`, chosen against `surface`.
    pub foreground: String,
    /// CSS colour for `--bar-border`.
    pub border: String,
    /// `--bar-height`, in device-independent pixels.
    pub height: i32,
}

/// sRGB hex from GDI's `0x00BBGGRR` order. GDI orders BGR, CSS orders RGB, so a
/// straight format of the number would paint black as blue.
fn css_hex(colour: u32) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        colour & 0xFF,
        (colour >> 8) & 0xFF,
        (colour >> 16) & 0xFF
    )
}

pub fn bar_theme(config: &BarConfig) -> BarTheme {
    use crate::config::PanelBackground as B;
    use crate::overlay::model::Theme as T;

    let colour = bar_colour(config);
    let light = surface_is_light(colour);
    let material = match config.background {
        B::Glass => "glass",
        B::Acrylic => "acrylic",
        B::Black | B::White => "opaque",
    };
    BarTheme {
        material,
        theme: match config.theme {
            T::Light => "light",
            _ => "dark",
        },
        popup_theme: if light { "light" } else { "dark" },
        surface: css_hex(colour),
        // The panel's own text tokens: --text on dark, --text on light.
        foreground: if light { "#373737" } else { "#c8c8c8" }.to_string(),
        // The panel's --border on light, --panel-edge on dark.
        border: if light {
            "rgba(0, 0, 0, 0.09)"
        } else {
            "rgba(255, 255, 255, 0.1)"
        }
        .to_string(),
        height: BAR_HEIGHT_DIP,
    }
}

/// Whether the strip has native glass behind it right now.
///
/// The pane is built by the glass worker after this thread's window exists, so the
/// live flag is read per poll rather than latched at creation. An opaque panel mode
/// wins over the lens exactly as it does for the page's surface: a black bar beside
/// a black panel is a choice, and a bar that went transparent under it would show
/// the desktop through a surface the user asked to be solid.
fn bar_native(config: &BarConfig, live: bool) -> bool {
    let _ = config;
    // Every look is the pane now - lens, acrylic, and a solid fill for the opaque
    // modes - so "native" is exactly "the pane presented". It used to be gated on
    // `!opaque` because the page painted those, and the page's WebView2 child is
    // hidden by the browser whenever it likes: dark and light came back a
    // transparent hole. The page is only the fallback for a lost pane, which is
    // exactly what `live == false` means.
    live
}

/// The live reading of [`bar_native`].
fn glass_native(config: &BarConfig) -> bool {
    bar_native(config, crate::overlay::refraction::bar_glass_live())
}

/// Only the WebView uses this transport; GPUI can consume the snapshot directly.
#[derive(serde::Serialize)]
pub(super) struct BarMessage<'a> {
    pub(super) t: &'static str,
    pub(super) v: BarPresentation<'a>,
}

/// Send one message to the page, fire-and-forget.
fn post_json(webview: &WebView, json: impl std::fmt::Display) {
    let json = json.to_string();
    let wv2 = webview.webview();
    let wide: Vec<u16> = json.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if let Err(error) = wv2.PostWebMessageAsJson(windows_core::PCWSTR::from_raw(wide.as_ptr()))
        {
            crate::logging::warn(&format!("[nex][bar] post failed: {error:?}"));
        }
    }
}

pub(super) fn run(
    initial: BarConfig,
    rx: Receiver<BarConfig>,
    actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
) {
    let mut config = initial;
    let mut window: Option<BarWindow> = None;
    let mut pointer_on_strip = false;
    let mut menu_open = false;
    // Edge detection for a click outside the popup: the window never activates,
    // so there is no focus loss to close it on.
    let mut mouse_down = false;
    let mut shown = false;
    let mut show_failure_reported = false;
    let mut retry_create_at = None;
    // Last native reading pushed to the page. None forces the first push after the
    // window appears, so a bar whose pane landed before the window did still drops
    // its surface. The pane is built on the worker's schedule, not this thread's,
    // so the flip is polled here rather than decided once at creation.
    let mut last_native: Option<bool> = None;
    // The look last handed to the worker: material plus the solid fill, as one
    // decision. Sending either half alone let a theme change land as
    // material-then-colour, which is the hop the user saw before it settled.
    let mut last_look: Option<(PanelMaterial, u32)> = None;

    'owner: loop {
        // A hung owner must never keep Explorer hidden.
        BAR_HEARTBEAT_MS.store(now_ms(), Ordering::Relaxed);
        pump_messages();

        let mut restyle = false;
        let mut presentation_changed = false;
        loop {
            match rx.try_recv() {
                Ok(cfg) if cfg != config => {
                    if cfg.enabled != config.enabled {
                        retry_create_at = None;
                    }
                    presentation_changed = true;
                    restyle |= cfg.background != config.background || cfg.theme != config.theme;
                    config = cfg;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'owner,
            }
        }

        if !config.enabled {
            // Off for good: the gate must not lean on a bar that will not return.
            BAR_AVAILABLE.store(false, Ordering::Relaxed);
        }
        // Fullscreen is the foreground window's rect, not the shell's busy
        // state: see bar_should_show.
        let fullscreen = crate::window_list::foreground_is_fullscreen();
        let wanted = bar_should_show(&config, fullscreen);
        // One look per change: the material and the fill travel together, and a
        // repeat tick sends nothing.
        let look = (bar_panel_material(config.background), bar_colour(&config));
        if last_look != Some(look) {
            last_look = Some(look);
            crate::overlay::refraction::set_bar_look(look.0, look.1);
        }

        if wanted && window.is_none() && retry_create_at.is_none_or(|at| Instant::now() >= at) {
            match BarWindow::create(&config, actions.clone()) {
                Ok(w) => {
                    // `shown` stays false until `show()` runs below. Setting it
                    // here is how this phase shipped a window that was created,
                    // reserved its edge and was never shown: `show()` is guarded
                    // on `!shown`, so the tick that created the window was also
                    // the tick that made the reveal unreachable. The strip held
                    // the edge and painted the desktop, which reads as paint in
                    // the wrong layer and is actually no show at all.
                    //
                    // Publish before showing: the glass worker puts the pane
                    // behind this window, and it reads the slot per pass. A handle
                    // nobody has is the flat strip again - the lens cannot be
                    // built against a window that does not exist.
                    crate::overlay::refraction::set_bar_window(w.hwnd.0 as isize);
                    retry_create_at = None;
                    window = Some(w);
                }
                Err(error) => {
                    // Once per attempt, not once per tick: the poll below is a
                    // second apart and this would otherwise be a line a second for
                    // as long as the edge stayed taken.
                    crate::logging::warn(&format!("[nex][bar] not shown: {error}"));
                    retry_create_at = Some(Instant::now() + Duration::from_secs(30));
                }
            }
        }

        // Never advertise an empty or unbounded shell surface as a working bar.
        if window.as_ref().is_some_and(|w| w.page.region_failed.get()) {
            BAR_SHOWN.store(false, Ordering::Relaxed);
            BAR_AVAILABLE.store(false, Ordering::Relaxed);
            drop(window.take());
            shown = false;
            retry_create_at = Some(Instant::now() + Duration::from_secs(2));
            crate::logging::warn(
                "[nex][bar] clipped input surface failed; rebuilding the fallback",
            );
        }
        if let Some(w) = window.as_mut() {
            // Page creation can take long enough for a fullscreen app to
            // arrive between the initial probe and the first reservation.
            let wanted = wanted && (shown || !crate::window_list::foreground_is_fullscreen());
            let opaque = matches!(
                config.background,
                crate::config::PanelBackground::White | crate::config::PanelBackground::Black
            );
            if w.page.opaque_popup != opaque {
                w.page.opaque_popup = opaque;
                if w.page.menu_rect.is_some() {
                    w.apply_region();
                }
            }
            let geometry_dirty = DISPLAY_DIRTY.swap(false, Ordering::AcqRel);
            let shell_dirty = reservation::take_callback();
            let position = if wanted && shown && (restyle || geometry_dirty) {
                w.apply_position()
            } else if wanted && shown && shell_dirty {
                w.reflow_edge()
            } else {
                Ok(())
            };
            if position.is_err() {
                w.release();
                shown = false;
                BAR_SHOWN.store(false, Ordering::Relaxed);
                BAR_AVAILABLE.store(false, Ordering::Relaxed);
            }
            if wanted && !shown {
                if w.show() {
                    shown = true;
                    show_failure_reported = false;
                    BAR_SHOWN.store(true, Ordering::Relaxed);
                    // It presented: from here the gate may trust it even when a
                    // fullscreen app makes it hide again.
                    BAR_AVAILABLE.store(true, Ordering::Relaxed);
                    w.raise_page();
                    crate::logging::info(&format!(
                        "[nex][bar] shown, top edge reserved ({}px)",
                        bar_height_px(w_dpi())
                    ));
                } else {
                    BAR_AVAILABLE.store(false, Ordering::Relaxed);
                    if !show_failure_reported {
                        show_failure_reported = true;
                        crate::logging::warn("[nex][bar] could not show; will retry");
                    }
                }
            } else if !wanted && shown {
                w.release();
                shown = false;
                BAR_SHOWN.store(false, Ordering::Relaxed);
                if config.enabled {
                    crate::logging::info("[nex][bar] hidden: a fullscreen app owns the screen");
                } else {
                    crate::logging::info("[nex][bar] hidden: turned off in settings");
                }
            }
            // A click on the strip is a command the page leaves behind, taken
            // here: the host owns what an action means, so the bar and the panel
            // cannot disagree about it. Only read while the pointer is on the
            // strip, which is the only place a click can start from - an
            // `evaluate_script` per second for a bar nobody is touching is a cost
            // with no answer at the other end.
            let brightness_changed = w.brightness.update(w.hwnd.0 as _, shown, geometry_dirty);
            pointer_on_strip = shown && w.pointer_on_strip();
            // Read while the pointer is on the strip - the only place a click can
            // start from - and while a popup is open, because the menu hangs below
            // the strip and choosing a row happens outside it.
            menu_open = shown && w.page.menu_rect.is_some();
            // A click outside the bar goes to another window; a no-activate bar
            // never hears about it as focus loss. The button state is polled
            // while the popup is open, and a fresh press outside both the strip
            // and the popup asks the page to close it.
            let pointer_down = unsafe {
                use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
                GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000 != 0
            };
            if menu_open && pointer_down && !mouse_down && w.cursor_outside_popup() {
                w.dismiss_popup();
            }
            mouse_down = pointer_down;
            if pointer_on_strip || menu_open {
                w.take_page_command();
            }
            let controls_changed = w.drain_page_command();

            let notifications_changed =
                crate::status::notifications::update_page(menu_open, &mut w.machine);
            let radios_changed = crate::status::take_radio_update();
            let native = glass_native(&config);
            let pane_changed = last_native != Some(native);
            match w.refresh.next(
                Instant::now(),
                shown,
                presentation_changed || pane_changed || notifications_changed,
                controls_changed || brightness_changed || radios_changed,
                STATUS_POLL,
            ) {
                refresh::Update::SampleAndPresent => {
                    let reading = w.brightness.reading();
                    w.machine = crate::status::read_with_brightness(reading.level, reading.token);
                    crate::status::notifications::update_page(menu_open, &mut w.machine);
                    w.push_state(&config, native);
                }
                refresh::Update::Present => w.push_state(&config, native),
                refresh::Update::None => {}
            }
            if shown && pane_changed {
                last_native = Some(native);
                crate::logging::info(&format!(
                    "[nex][bar] native={native} live={} opaque={} enabled={}",
                    crate::overlay::refraction::bar_glass_live(),
                    config.background.is_opaque(),
                    config.enabled,
                ));
                // The page is the chrome layer and stays up: it draws the strip's
                // contents over the pane, so hiding it - then showing it again -
                // is what made an opaque bar a transparent hole. WebView2 restores
                // its child HWND on its own schedule, so visibility is not ours to
                // toggle; only the pane's cloak is. Raising after the push keeps
                // the surface from landing over the contents the push just set.
                w.raise_page();
                // Read back what the page actually applied. "The host sent
                // native=true" and "the page heard it" are the two halves a
                // flat strip can fail between, and only the second is visible.
                w.probe_native();
            }
        }

        // A failed or hidden strip cannot have a visible backing pane.
        crate::overlay::refraction::set_bar_glass_shown(shown);

        // Wait for the next poll, but keep pumping the thread's message queue
        // while we do. WebView2 delivers its async work - the result of an
        // `ExecuteScript`, an incoming `postMessage` - through this thread's
        // queue, and one `PeekMessage` burst per second left the bar's page
        // unable to hear the host at all: `native` stayed painted over a live
        // pane because the page never learned the pane was there.
        //
        // `MsgWaitForMultipleObjects` blocks until a message arrives rather than
        // spinning, so this is a wakeup source only when there is work, not 250
        // wakeups a second of our own making.
        let slice = if pointer_on_strip || menu_open {
            HOVER_POLL_MS
        } else if shown {
            VISIBLE_POLL_MS
        } else {
            FULLSCREEN_POLL_MS
        };
        wait_pumping(Duration::from_millis(slice));
    }
    drop(window);
}

/// DPI of the bar's monitor, read fresh because a window can move displays.
fn w_dpi() -> u32 {
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    unsafe { GetDpiForSystem() }.max(96)
}

/// Only this presenter understands fractional CSS layout. Keep actions and the
/// legacy whole-DIP popup command on the existing shared IPC parser.
#[derive(Clone, Debug)]
enum PresenterCommand {
    Popup(region::LayoutRect),
    PopupClosed,
    Action(crate::overlay::ipc::BarAction),
}
fn presenter_command(name: &str) -> Option<PresenterCommand> {
    if let Some(raw) = name.strip_prefix("menulayout|") {
        return region::LayoutRect::parse(raw).map(PresenterCommand::Popup);
    }
    use crate::overlay::ipc::BarCommand;
    Some(match crate::overlay::ipc::parse_bar_command(name)? {
        BarCommand::Popup(rect) => PresenterCommand::Popup(region::LayoutRect {
            x: rect.x * 64,
            y: rect.y * 64,
            width: rect.width * 64,
            height: rect.height * 64,
        }),
        BarCommand::PopupClosed => PresenterCommand::PopupClosed,
        BarCommand::Action(action) => PresenterCommand::Action(action),
    })
}

#[derive(Default)]
pub(super) struct Page {
    region_failed: std::cell::Cell<bool>,
    /// The page inside the reserved edge, built here on this thread.
    ///
    /// Not on the host thread: that is where the panel's environment is built, and
    /// putting the bar's page beside it blocked the UI thread for 7.7 s on the first
    /// bar (`ui_cmd_slow cmd=BarWindow ms=7753`). The hazard the host thread was
    /// avoiding is *concurrent* creation over one user-data folder, not creation
    /// from another thread, so `overlay::lock_webview_build` serialises every
    /// creation in the process and the bar's page can be built where its window is.
    webview: Option<WebView>,
    /// WebView layout units. Snap endpoints once, not position and size independently.
    menu_rect: Option<region::LayoutRect>,
    /// Translucent materials are painted by Windows, not just by WebView2.
    opaque_popup: bool,
    /// Whether an `evaluate_script` asking the page for its command is still in
    /// flight. The callback answers on the page's clock; without this the loop
    /// started a new evaluation every 50 ms and let them pile up.
    pending_read: std::sync::Arc<AtomicBool>,
    /// The commands the page left behind.
    ///
    /// `evaluate_script_with_callback` answers on the page's clock, not this loop's,
    /// so a command cannot be returned from the call that asked for it: the callback
    /// parks it here and the next pass takes it. The loop runs at least once per
    /// `HOVER_POLL_MS` while the pointer is on the strip, which is faster than a
    /// person can see. A list rather than one slot because one click can produce
    /// two: closing a menu and running its row are separate commands.
    pending: std::sync::Arc<std::sync::Mutex<Vec<PresenterCommand>>>,
}

impl Page {
    pub(super) fn close(&mut self) {
        crate::overlay::refraction::set_bar_glass_shown(false);
        crate::overlay::refraction::set_bar_window(0);
        drop(self.webview.take());
    }
}

/// The bar's own HWND, wearing the handle trait `wry` asks for.
///
/// The window is created by this thread and lives for the life of the process:
/// hiding is `ShowWindow(SW_HIDE)`, and nothing but the process ending destroys it
/// - which takes the page with it.
struct BarParent(isize);

impl wry::raw_window_handle::HasWindowHandle for BarParent {
    fn window_handle(
        &self,
    ) -> Result<wry::raw_window_handle::WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        use wry::raw_window_handle::{
            HandleError, RawWindowHandle, Win32WindowHandle, WindowHandle,
        };
        let Some(hwnd) = std::num::NonZeroIsize::new(self.0) else {
            return Err(HandleError::Unavailable);
        };
        let handle = Win32WindowHandle::new(hwnd);
        // SAFETY: see `BarParent` - the HWND outlives the page.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

impl BarWindow {
    fn create(
        config: &BarConfig,
        actions: crossbeam_channel::Sender<crate::overlay::model::OverlayEvent>,
    ) -> Result<Self, String> {
        let mut window = Self::create_owner(actions)?;
        // A browser startup failure must never reserve usable desktop space.
        window.apply_position()?;
        window.build_page(config)?;
        Ok(window)
    }

    /// Build the page inside the window, and seed it with the strip's palette.
    ///
    /// The palette is injected as an initialization script rather than waiting for
    /// the first `PostWebMessageAsJson`, because the first paint is exactly the one
    /// a pixel test reads: a strip that shows transparent and corrects itself one
    /// message later is the gap, not the fix.
    fn build_page(&mut self, config: &BarConfig) -> Result<(), String> {
        let actions = self.actions.clone();
        let native = glass_native(config);
        let machine = &self.machine;
        crate::logging::info(&format!(
            "[nex][bar] page seeded native={native} (live={}, opaque={})",
            crate::overlay::refraction::bar_glass_live(),
            config.background.is_opaque(),
        ));
        let init = [
            "window.__NEX_BAR_STATE__ = ",
            &serde_json::to_string(&BarPresentation::capture(config, machine, native))
                .map_err(|err| format!("encode initial bar state: {err}"))?,
            ";\n",
            // A page that never ran leaves a flat strip and says nothing. Report
            // the failure on the only channel the host can read.
            "window.addEventListener('error', function () { try { window.chrome.webview.postMessage({ t: 'barError' }); } catch (_) {} });\n",
            "try { window.chrome.webview.postMessage({ t: 'barInit' }); } catch (_) {}\n",
        ]
        .concat();
        // Serialised across the process: the panel and the settings window create
        // their environments on the host thread, and two creations over one
        // user-data folder at once is `ERROR_INVALID_STATE`.
        let _env = crate::overlay::lock_webview_build();
        let page = WebViewBuilder::new()
            .with_initialization_script(DISABLE_NATIVE_CONTEXT_MENU)
            .with_initialization_script(init)
            .with_additional_browser_args(WEBVIEW_BROWSER_ARGS)
            .with_ipc_handler(move |req| {
                // Actions still use the same dispatcher. Diagnostics never
                // record content from an untrusted page message.
                let body = req.body();
                match crate::overlay::ipc::parse_bar_action(body) {
                    Some(action) => dispatch_bar_action(&actions, action),
                    None => match bar_page_diagnostic(body) {
                        Some(message @ "[nex][bar] page error") => crate::logging::warn(message),
                        Some(message) => crate::logging::info(message),
                        None => {}
                    },
                }
            })
            .with_background_color((0, 0, 0, 0))
            .with_url("nexasset://localhost/bar.html")
            .with_custom_protocol("nexasset".into(), move |_id, request| {
                crate::overlay::host::serve_asset(request, false)
            })
            .build(&BarParent(self.hwnd.0 as isize))
            .map_err(|e| format!("CreateWebView(bar) failed: {e}"))?;
        // Start visible on the controller always: `put_IsVisible(false)` then
        // `true` does not reliably restore a visual-hosting page (the WRY child
        // stayed hidden and the strip went a transparent hole in opaque mode).
        // Visibility is the child window's alone, toggled in `set_page_visible`.
        let _ = page.set_visible(true);
        self.page.webview = Some(page);
        Ok(())
    }

    /// Is the pointer on the strip?
    ///
    /// The strip's page is a child window, so the parent never sees the mouse
    /// move over it and cannot track a hover. The cursor position can be asked
    /// for directly, and against the strip's own rect it is the answer a hover
    /// flag would have carried.
    fn pointer_on_strip(&self) -> bool {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            return false;
        }
        let mut rect = RECT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut rect) }
            .is_err()
        {
            return false;
        }
        // The window is BAR_MENU_AREA_DIP taller than the strip so a popup has
        // room to draw. The pointer only counts as "on the strip" in the strip's
        // own band - the rest is popup room, and when no popup is open it is
        // another app's screen, not ours to poll at 16 ms.
        let strip_h =
            bar_height_px(unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) });
        point.x >= rect.left
            && point.x < rect.right
            && point.y >= rect.top
            && point.y < rect.top + strip_h
    }

    /// Is the cursor outside both the strip and the open popup?
    ///
    /// Use the installed pixel region, not a separately scaled bounding box.
    /// A press in a clear corner belongs to the app below and dismisses the menu.
    fn cursor_outside_popup(&self) -> bool {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

        if self.page.menu_rect.is_none() {
            return false;
        }
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            return false;
        }
        let mut window = RECT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut window) }
            .is_err()
        {
            return false;
        }
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let strip_h = bar_height_px(dpi as u32);
        let in_strip = point.x >= window.left
            && point.x < window.right
            && point.y >= window.top
            && point.y < window.top + strip_h;
        // Match the actual HWND region, including its clear rounded cutouts.
        !in_strip
            && region::contains(self.hwnd, point.x - window.left, point.y - window.top)
                == Some(false)
    }

    /// Ask the page to close its open popup through its own close path.
    fn dismiss_popup(&self) {
        if let Some(page) = self.page.webview.as_ref() {
            let _ = page.evaluate_script(
                "window.__NEX_BAR_CLOSE_POPUP__ && window.__NEX_BAR_CLOSE_POPUP__()",
            );
        }
    }

    /// Take one pending command the page left behind.
    ///
    /// The transports that were supposed to carry this are both dead: the page's
    /// `chrome.webview.postMessage` never reaches `with_ipc_handler`, and a
    /// `fetch` to the custom scheme never reaches the protocol handler (no
    /// `/bar/action` line in the asset log). `evaluate_script_with_callback` is
    /// the one channel proven to work both ways - the palette read-back crosses
    /// it - so the page leaves a command in `window.__NEX_BAR_CMD__` and this takes
    /// it, clearing it in the same script so a click cannot fire twice.
    fn take_page_command(&mut self) {
        // Two slots, drained together: the popup rectangle and the last action.
        // They are separate because one click can set both - a menu row closes
        // its popup and then runs - and a single slot kept only the last, which
        // left the window's region expanded with nothing in front of it.
        // The array is returned as a value, not stringified: the callback already
        // hands back the result's JSON, so `JSON.stringify(out)` arrived as one
        // string ("[\"menu|updates\"]") and every click was dispatched as an
        // action with that literal name. The page and the host agree on a list.
        const JS: &str = "(function(){var out=[];var popup=window.__NEX_BAR_POPUP__||'';var cmd=window.__NEX_BAR_CMD__||'';window.__NEX_BAR_POPUP__='';window.__NEX_BAR_CMD__='';if(popup)out.push(popup);if(cmd)out.push(cmd);return out;})()";
        // One read in flight at a time. The callback answers on the page's
        // clock, so starting a new evaluation every poll put a growing queue of
        // script calls between the click and its answer.
        if self.page.pending_read.swap(true, Ordering::Relaxed) {
            return;
        }
        let Some(page) = self.page.webview.as_ref() else {
            self.page.pending_read.store(false, Ordering::Relaxed);
            return;
        };
        let pending = self.page.pending.clone();
        let done = self.page.pending_read.clone();
        let result = page.evaluate_script_with_callback(JS, move |value| {
            done.store(false, Ordering::Relaxed);
            // The callback hands back the *JSON text* of the result, not the
            // string: an empty command arrives as `""`, two quote characters,
            // which is not empty and was being dispatched as an action named
            // `""` on every pass. Decode it, and fall back to the raw text only
            // when it is not JSON at all.
            let names: Vec<String> = match serde_json::from_str::<serde_json::Value>(&value) {
                Ok(serde_json::Value::Array(items)) => items
                    .into_iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect(),
                // A page from before the split answers with one bare string.
                Ok(serde_json::Value::String(s)) => vec![s],
                _ => return,
            };
            let mut commands = Vec::new();
            for name in names {
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }
                if let Some(command) = presenter_command(name) {
                    commands.push(command);
                }
            }
            if commands.is_empty() {
                return;
            }
            if let Ok(mut slot) = pending.lock() {
                slot.extend(commands);
            }
        });
        if result.is_err() {
            // The callback never registered, so nothing will clear the flag.
            self.page.pending_read.store(false, Ordering::Relaxed);
        }
    }

    /// Take the command the page left, now that its callback has answered.
    ///
    /// The popup's rectangle is the only command that changes the window: it makes
    /// the strip's window clickable below the strip, which is the one thing a 30 px
    /// window cannot offer a popup that hangs below it.
    fn drain_page_command(&mut self) -> bool {
        let mut refresh_status = false;
        let commands: Vec<_> = self
            .page
            .pending
            .lock()
            .map(|mut slot| std::mem::take(&mut *slot))
            .unwrap_or_default();
        for command in commands {
            match command {
                PresenterCommand::Popup(rect) => {
                    crate::logging::info(&format!(
                        "[nex][bar] popup layout {}x{} at {},{} (1/64 DIP)",
                        rect.width, rect.height, rect.x, rect.y
                    ));
                    self.page.menu_rect = Some(rect);
                    self.apply_region();
                }
                PresenterCommand::PopupClosed => {
                    crate::logging::info("[nex][bar] popup closed");
                    self.page.menu_rect = None;
                    self.apply_region();
                }
                // A volume change is not an event the runtime handles: it is the
                // machine's state moving, so it is applied here and the strip is
                // repainted from a fresh read rather than from what the page guesses the
                // new level is.
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Volume(percent)) => {
                    // No push: the page is already showing the value under the
                    // user's hand, and a full state read here (network, radios,
                    // devices, mixer) is what made the strip stutter while the
                    // slider moved. The ten-second poll corrects it.
                    crate::status::set_volume(percent);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Radio { kind, on }) => {
                    // Switched on the worker that owns the WinRT apartment; the page is
                    // repainted from the next read, not from what it just asked for.
                    crate::logging::info(&format!("[nex][bar] radio {kind} -> {on}"));
                    crate::status::set_radio(&kind, on);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Brightness(percent)) => {
                    // Off this thread: a monitor round trip can block for
                    // seconds, and this thread is the strip's WebView.
                    self.brightness.set(
                        self.hwnd.0 as _,
                        self.machine.brightness_generation,
                        percent,
                    );
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::AppVolume {
                    id,
                    percent,
                }) => {
                    // Applied on the worker that owns the COM apartment. The page
                    // is already showing this level, so no state read here.
                    crate::status::set_app_volume(&id, percent);
                    crate::logging::info(&format!("[nex][bar] app volume {percent}%"));
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Dnd(on)) => {
                    if let Err(error) = crate::status::set_dnd(on) {
                        crate::logging::warn(&format!("[nex][bar] do not disturb: {error}"));
                    }
                    refresh_status = true;
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::Mute(muted)) => {
                    // The page flips its own icon on the click; the endpoint is
                    // the worker's to change.
                    crate::status::set_muted(muted);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::MicVolume(percent)) => {
                    crate::status::set_mic_volume(percent);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::MicMute(muted)) => {
                    crate::status::set_mic_muted(muted);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::SetDevice(id)) => {
                    // Applied on the audio worker, which owns the COM apartment.
                    // The page marks the row active at once; a refusal is logged
                    // there and the next state push puts the mark back.
                    crate::status::set_default_device(&id);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::DismissNotification(
                    id,
                )) => {
                    crate::status::dismiss_notification(id);
                }
                PresenterCommand::Action(crate::overlay::ipc::BarAction::ClearNotifications) => {
                    crate::status::clear_notifications();
                }
                PresenterCommand::Action(action) => dispatch_bar_action(&self.actions, action),
            }
        }
        refresh_status
    }

    /// Push the strip's palette to the page.
    ///
    /// The script corrects the surface attribute even if the page listener has
    /// not registered yet; the status payload is only for the renderer.
    fn push_state(&self, config: &BarConfig, native: bool) {
        if let Some(page) = self.page.webview.as_ref() {
            let machine = &self.machine;
            let message = BarMessage {
                t: "barState",
                v: BarPresentation::capture(config, machine, native),
            };
            let Ok(json) = serde_json::to_string(&message) else {
                crate::logging::warn("[nex][bar] could not encode bar state");
                return;
            };
            post_json(page, json);
            let js = format!(
                "document.documentElement.dataset.barNative = \"{}\";",
                if native { "true" } else { "false" }
            );
            if let Err(error) = page.evaluate_script(&js) {
                crate::logging::warn(&format!("[nex][bar] native eval failed: {error:?}"));
            }
        } else {
            crate::logging::warn("[nex][bar] push skipped: no page");
        }
    }

    /// Put the page above the pane.
    ///
    /// Two windows, two layers: the pane is the surface (the refracted desktop, or
    /// a solid fill in the opaque modes) and the page is the chrome drawn on it.
    /// Both are topmost, so ordering among them is by insertion, and the worker
    /// inserts the pane's window when it builds it - which put the surface back
    /// over the contents. Raising the page after every show and every native flip
    /// keeps the strip composed in that order. `SWP_NOACTIVATE`: taking focus here
    /// would deactivate the window the user is typing into.
    fn raise_page(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    /// One-shot diagnostic: read back what the page actually applied.
    ///
    /// `data-bar-native` is the fact that decides whether the strip paints its
    /// token, and it is not visible from Rust. Evaluating it and logging the
    /// answer is how "the host sent native=true" is told apart from "the page
    /// heard it" - the two halves a flat strip can fail between.
    fn probe_native(&self) {
        if let Some(page) = self.page.webview.as_ref() {
            let _ = page.evaluate_script_with_callback(
                "(document.documentElement.dataset.barNative || 'unset')",
                |value| {
                    crate::logging::info(&format!("[nex][bar] page native={value} (read back)"));
                },
            );
        }
    }

    fn apply_position(&mut self) -> Result<(), String> {
        self.edge.place(BAR_MENU_AREA_DIP)?;
        self.apply_region();
        Ok(())
    }

    fn reflow_edge(&mut self) -> Result<(), String> {
        if self.edge.reflow(BAR_MENU_AREA_DIP)? {
            self.apply_region();
        }
        Ok(())
    }

    /// Make only the strip - and the popup, while it is open - clickable.
    ///
    /// The region clips both input and paint. The page lays out its full height;
    /// the shell routes a click to whatever is under the region's
    /// complement. That is what keeps a menu from eating the title bar of the app
    /// beneath it, and it is the same mechanism that trimmed the glass pane's shadow
    /// band.
    fn apply_region(&self) -> bool {
        let applied = self.install_region();
        self.page.region_failed.set(!applied);
        applied
    }

    fn install_region(&self) -> bool {
        use windows::Win32::UI::HiDpi::GetDpiForWindow;

        let mut client = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut client) }.is_err() {
            return false;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let strip_h = bar_height_px(dpi as u32);
        let face = self
            .page
            .menu_rect
            .map(|p| region::PopupFace::from_layout(p.x, p.y, p.width, p.height, dpi as u32));
        let popup = face.map(|f| f.bounds(self.page.opaque_popup));
        region::geometry(client.right, client.bottom, strip_h, false, popup).is_some_and(|shape| {
            region::install_presenter(self.hwnd, shape, face.filter(|_| self.page.opaque_popup))
        })
    }

    /// Show the strip, and say whether it really is on screen.
    ///
    /// The caller uses the answer to decide whether the taskbar may be gated:
    /// a bar that failed to reserve its edge must not be treated as present.
    fn show(&mut self) -> bool {
        if self.edge.acquire(BAR_MENU_AREA_DIP).is_err() {
            self.release();
            return false;
        }
        if !self.apply_region() {
            self.release();
            return false;
        }
        let visible = unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool()
        };
        if !visible {
            self.release();
        }
        visible
    }
}

/// Accept a small fixed category, never arbitrary diagnostic text or status.
fn bar_page_diagnostic(body: &str) -> Option<&'static str> {
    #[derive(serde::Deserialize)]
    struct PageEvent<'a> {
        t: &'a str,
    }
    if body.len() > 512 {
        return None;
    }
    match serde_json::from_str::<PageEvent<'_>>(body).ok()?.t {
        "barInit" => Some("[nex][bar] page initialized"),
        "barApplied" => Some("[nex][bar] page applied state"),
        "barError" => Some("[nex][bar] page error"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appbar_diagnostics_return_only_fixed_labels() {
        assert_eq!(
            bar_page_diagnostic(
                r#"{"t":"barInit","state":{"ssid":"fixture wifi","notifications":[{"body":"fixture note"}]}}"#
            ),
            Some("[nex][bar] page initialized")
        );
        assert_eq!(
            bar_page_diagnostic(r#"{"t":"barApplied","native":"true","material":"fixture"}"#),
            Some("[nex][bar] page applied state")
        );
        assert_eq!(
            bar_page_diagnostic(r#"{"t":"barError","m":"fixture path or message"}"#),
            Some("[nex][bar] page error")
        );
        assert_eq!(bar_page_diagnostic(r#"{"t":"fixture event"}"#), None);
        assert_eq!(bar_page_diagnostic("not json"), None);
        let oversized = format!(r#"{{"t":"barError","m":"{}"}}"#, "x".repeat(512));
        assert_eq!(bar_page_diagnostic(&oversized), None);
    }

    #[test]
    fn appbar_diagnostics_do_not_consume_actions() {
        let body = r#"{"t":"barAction","action":"settings"}"#;
        assert_eq!(bar_page_diagnostic(body), None);
        let action = crate::overlay::ipc::parse_bar_action(body).expect("settings action");
        let (tx, rx) = crossbeam_channel::unbounded();
        dispatch_bar_action(&tx, action);
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::overlay::model::OverlayEvent::OpenSettings)
        ));
    }
}
