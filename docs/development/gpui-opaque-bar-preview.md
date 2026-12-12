# Native AppBar and opaque preview (CIQ-402 / CIQ-365)

## Page-free host (opt-in)

A GPUI build with `NEX_GPUI_SPIKE_ONLY=1` and `NEX_GPUI_NATIVE_BAR=1`
uses a Win32 reservation owner and the GPUI strip and popups. This wins
over the older opaque preview. **No AppBar WebView or backing glass pane
is created.** Other surfaces can still use WebView2. Black and White use
their normal colors. Acrylic and Glass intentionally keep solid native
chrome in the current system theme rather than restoring the old bar.
This is not an optical-materials change.

The edge HWND has an empty input region, no popup room and no page.
Preparing the GPUI window does not reserve desktop space. After the
correctly sized frame, the owner acquires one shell edge and checks the
committed physical band again before uncloaking. If the Shell moved it,
Nex releases the edge and requests a new frame at the corrected position.
A missing bridge, rejected reservation, unusable layout, viewport loss,
stale renderer heartbeat or failed popup releases the edge, revokes
input and retries with backoff. Fullscreen is a normal release; on return
Nex asks for a fresh frame without failure backoff. Disabling or quitting
drops the owner. Only a currently verified visible frame is advertised.

Explorer and the tray stay available. `NEX_APPBAR_DOCK_PREVIEW=replace`
is incompatible with this mode and ignored with a warning. Without the
GPUI-only prerequisite the normal bar is retained, but explicit native
intent still disarms taskbar replacement. To leave the mode, unset
`NEX_GPUI_NATIVE_BAR` and restart. No persistent setting is changed.

### Control Center (page-free mode only)

There are four strip targets. **Nex** owns the existing update action and
shows a dot when an update is available. **Search** opens the launcher.
The centered **clock** opens Calendar. The **speaker, connection, optional
battery and sliders** are one target opening Controls. Compact layouts
shorten Search and drop the date before sacrificing the time. A live mic
gets a privacy symbol; with enough room and an unambiguous endpoint, the
speaker also names the current Windows default. This is not a claim that
a call is active or that any particular app uses that device.

Controls replaces its content inside one anchored popup. Network and
Bluetooth in the header open detail pages; they do not toggle the radios.
Sound expands available playback devices. Only choosing an alternative
requests a switch. Mixer and microphone opens the full audio panel, and
Display keeps the brightness, dock and settings controls. Backspace
returns to Controls, Escape dismisses, and Up/Down, Home/End and Enter
include the pinned header in keyboard order. A changed device, session,
radio or monitor binding clears selection instead of handing keyboard
focus to a replacement at the same slot. No device ID goes to the painter.

### Page-free check (Windows PowerShell)

Stop Nex normally and enable Desktop bar. Keep taskbar replacement off and
use an account without private notifications. In a fresh PowerShell:

```powershell
$env:CARGO_TARGET_DIR = 'G:\nex-target'
$env:CARGO_BUILD_JOBS = '1'
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
if ($LASTEXITCODE) { throw 'Build failed' }
$env:NEX_SKIP_STARTUP_SYNC = '1'
$env:NEX_GPUI_SPIKE_ONLY = '1'
$env:NEX_GPUI_NATIVE_BAR = '1'
& (Join-Path $env:CARGO_TARGET_DIR 'release\NexUIProcess.exe') --foreground
```

- [ ] In this launch only, find `[nex][bar] page-free GPUI strip presented`.
      No `[nex][bar] page seeded`, `page initialized` or `strip pane ready`.
      One reserve (30/38/45 pixels at 100/125/150%). Explorer and tray remain.
- [ ] With a blank editor, open Nex, Search and the centered calendar.
      The clock stays centered when the Controls summary changes.
- [ ] Click anywhere in the right-hand status group. Confirm the diagnostic
      `[nex][bar] native Control Center presented`. Expand/collapse Sound.
      Open Mixer and microphone, Display, Network and Bluetooth. Backspace
      returns to Controls in the same anchored popup. No radio, device,
      notification or permission changes are needed for this check.
- [ ] Navigate with arrows, Home and End. Escape returns typing to the
      editor and the first outside click lands. Re-clicking the status group
      when a detail is open closes the popup; no focus-stealing second window.
- [ ] White/Black and, optionally, Glass/Acrylic all keep native menus, not
      the old bar. Optical materials are deliberately not being tested.
- [ ] Fullscreen and exit twice. Each time the bar disappears and returns
      once. A normal maximized window stays below the strip. Disable/re-enable,
      then quit normally: no invisible click target, gap or extra reservation.

## Older mixed preview (separate opt-in)

Leave `NEX_GPUI_NATIVE_BAR` unset for this comparison.

With a GPUI-only launcher, an enabled **Black or White** desktop bar, and
`NEX_GPUI_OPAQUE_BAR=1`, GPUI can present the 30-DIP strip. This does not
enable Windows taskbar replacement or hide Explorer. Without the preview
switch, without GPUI, on acrylic/glass, or on an unusually narrow monitor
(<680 logical pixels), the original bar remains. If the two menu runs
together cannot fit, Nex stays on WebView rather than hiding a control.

The original AppBar HWND keeps the **single shell reservation**. All six
dropdowns (Nex, Network, Bluetooth, Display, Sound and Calendar) now use
bounded native windows; none reserves space. In this intermediate stack
the original WebView is still constructed for fallback, but no GPUI popup
request or health check depends on JavaScript. The native
strip is a separate non-activating tool window. Search and Updates use the
original host actions. Windows device identities stay on the host. The Rust
owner samples short date and time together at the local minute boundary.

**Calendar** uses the Windows regional first weekday, short weekday labels,
and a six-week Gregorian grid with neighboring dates. The visible month
follows local midnight unless the user is browsing another month. Today or
T returns to this month. The month label uses the Windows year/month format
when Gregorian; the numeric year-month fallback avoids applying a different
calendar to those cells.

Only a presented native Calendar subscribes to notification history in GPUI.
It starts empty on every open. A bounded WinRT worker checks existing access
without requesting it. Denial, timeouts and read failures clear old rows.
Only the latest 30 entries with verified identities are listed. A deliberate
Dismiss names a slot in the presented revision. **Clear shown** requires
confirmation and only targets that batch, not all notifications in Windows.
The worker checks access and rereads the matching item (including its full
creation timestamp, app identity and contents) directly before removal.
Windows exposes removal by ID, not an atomic compare-and-remove. Opening
notification settings hands Do not disturb control to Windows; the native
menu does not write the global toast preference.

Display reads the current AppBar monitor off the UI thread. DDC/CI is optional:
only one physical output with a readable brightness range and the brightness
capability gets a slider. An internal panel without DDC/CI, an ambiguous clone
group, or a refused operation has **Open display settings** instead. We do not
probe by setting the current value. Windows requires a [physical handle for
brightness](https://learn.microsoft.com/en-us/windows/win32/api/highlevelmonitorconfigurationapi/nf-highlevelmonitorconfigurationapi-getmonitorbrightness);
a logical HMONITOR is not a substitute. Only an explicit slider commit may
write; an operation already in the driver may finish. Periodic sampling uses
the retained physical object, and release/rebind discards pending old work.

Sound uses cached Core Audio readings: master output, microphone, the default
devices, and a per-session mixer. Levels and mute are independent; the slider
does not unmute. Device and session IDs stay with the host, which rechecks the
actual default before applying a command on the audio worker. A disappearing
device or session cannot redirect a stale gesture to a different one. If
endpoints are missing, the menu still offers **Open sound settings**.

A replacement starts cloaked. The owner checks its generation, device-pixel
client size/DPI, a completed content frame, and a closed fallback menu
before switching. Failure, timeout, fullscreen, disable, display/scale changes
and launcher loss cannot make a late frame replace the fallback. Existing
popup actions remain host-authoritative. Look for the diagnostic
`[nex][bar] native opaque strip presented; six native dropdowns`:
a working fallback in the same place is **not** evidence that GPUI rendered.
The `native=true` and `strip glass live=true` messages describe the retained
WebView bar's background, not the GPUI renderer. When the native preview is
requested, `GPUI opaque preview bridge installed` confirms initialization and
`GPUI preview unavailable` or `GPUI preview fallback` reports why the old
renderer remained visible. These diagnostics do not include user content.
The preview overrides GPUI's titleless non-client insets for this window only, as
the native dock does. The full 30-DIP window is client area. It must still match
the reserved client rectangle and DPI exactly before reveal; placement failures
report both requested and observed client bounds.
Before handoff, the owner schedules a paint after applying the first valid clock
model; heartbeat retries ask for a paint only while its first frame is missing.
If GPUI still has a stale size, it is synchronized once from the measured native
client rectangle. The first frame is acknowledged on a subsequent platform
turn only if its viewport, DPI, window identity and native geometry still match.

## Local verification (Windows PowerShell)

On the PR branch with Nex stopped, enable the normal desktop bar in settings
and select Black or White. Keep taskbar replacement off for this check.
The opt-out below protects the installed startup entry for this test launch.

```powershell
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
$env:NEX_SKIP_STARTUP_SYNC = '1'
$env:NEX_GPUI_SPIKE_ONLY = '1'
$env:NEX_GPUI_OPAQUE_BAR = '1'
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
& (Join-Path $target 'release\NexUIProcess.exe') --foreground
```

Tick passes; for a failure, give the scale/material and what happened.

- [ ] On first show there is one strip, no empty/doubled reserve. Confirm the native-presented diagnostic. At 100/125/150% the top reserve is 30/38/45 physical pixels; Search is in the left menu. At 820 logical pixels or narrower the date is omitted.
- [ ] Type a few letters in a blank Notepad document. Without focusing Nex intentionally, click each of Nex menu, network, Bluetooth, sound, display and clock/calendar. Exactly one correct popup appears. At 125% and 150%, its first and last rows are clickable at the painted position below the strip, not one strip-height above or below.
- [ ] Open **Nex**: the log says `[nex][bar] native Nex dropdown presented`. Arrow keys select real rows, Home/End move to the ends, Escape closes, and the first outside click reaches the app you clicked. Reopen, choose **Nex settings** once by keyboard and once by click; each invocation should open settings once. Do not invoke lock, sleep, restart, shutdown, sign out, or Quit for this test.
- [ ] At 100%, 125%, 150%, check smooth corners, readable Black/White text, and first/last rows on small work areas. Alternate Nex → Sound → Nex rapidly: only one menu should remain visible. Check that crossing a minute changes the clock with all menus closed.
- [ ] Click the clock. Look for `[nex][bar] native Calendar dropdown presented`. Check six rows, the local week start, adjacent dates, today, previous/next arrows, Left/Right and T. A long list scrolls without moving the strip. An empty or unavailable list still offers notification settings. Do not grant access, dismiss or clear notifications, or change Windows preferences.
- [ ] Click Network and Bluetooth. Each opens below its corresponding icon; its log diagnostic contains `native Network dropdown presented` or `native Bluetooth dropdown presented`. Only one popup appears as you switch directly between them. Known Bluetooth devices are not labeled connected; Network distinguishes Online, Local, and Offline.
- [ ] Arrow keys navigate enabled actions but skip informational device rows. An absent or ambiguous radio has no toggle. **Open network settings** and **Open Bluetooth settings** open their corresponding Windows Settings pages; no real radio needs to be toggled. Long inventories scroll; the Settings action remains reachable using End. Press Escape or click outside to dismiss.
- [ ] Open Sound and compare the default output/input and any active app names with Windows Sound settings. With only one device or no input, missing controls are not fake zero readings; the Settings row remains reachable. A slider and its explicit mute action are separate. Opening, scrolling or dismissing the mixer does not change volume, mute, devices or microphone privacy. No hardware changes are required.
- [ ] Open Display: the native diagnostic names Display. The menu offers Dock auto-hide and Windows Display Settings; with no unambiguous supported physical monitor it says brightness is unavailable. On a supported monitor the slider shows the reported value. Merely opening, navigating past, or dismissing this menu does **not** set brightness. You do not have to change brightness or a dock setting for this test.
- [ ] Arrow Up/Down select controls; a selected slider supports Left/Right (1 point) and Page Up/Down (10). A drag previews locally, with a single set only on release; Escape cancels. The host rechecks its current physical-monitor receipt. Continuously dragging should not queue hardware operations.
- [ ] Re-click a toggle or press Escape to dismiss; type again without clicking Notepad: the letters still go into the same document. Open a popup again and click an uncovered part of Notepad below or beside it: that **first click** lands in Notepad. No tall invisible window intercepts the click. (Search is intentionally different: it focuses the launcher.)
- [ ] Search opens the launcher intentionally; type on first open. If an update indicator is already present, it opens the normal update view. Do not change devices, execute power actions, or clear notifications for this test.
- [ ] Switch Black ↔ White and compare text/icon contrast; test with/without a monitor scale change. Reopen the menu: still one popup, no stale pixels or displaced clicks. Acrylic/glass continue using the previous bar.
- [ ] Fullscreen, return, disable/re-enable the bar, and quit normally. The work area returns when released and is reserved only once when restored. Windows taskbar preferences are unchanged.
- [ ] Stop Nex, remove the preview switch (`Remove-Item Env:NEX_GPUI_OPAQUE_BAR`), restart: the WebView strip and popup controls still work. Removing the GPUI-only flag also restores the normal launcher.

Cloud tests check geometry, generation and command routing. The reference
Chromium measurements and Windows-target compilation do **not** establish
native focus, running-shell reservation, screenshot, or frame-time parity.

For the exact Windows CI run, inspect the GPUI test step for
`gpui_synthetic_hwnd_has_exactly_the_requested_input_region ... ok` and the
`gpui_native_bar_tests` and `gpui_bar_layout_tests` cases. The HWND fixture is
never shown and never registers a shell AppBar; it cannot substitute for the
live foreground, taskbar and popup-offset checks above.

## Same-edge reservation reflow (CIQ-387)

Explorer notifies the original NexBar owner when another AppBar takes, resizes
or releases the same edge. Nex re-queries the strip on its owner loop. Settled
geometry does not cause another shell broadcast. Only Nex's own bar moves;
this does not reposition restored application windows or change taskbar settings.

**Reversible two-AppBar test (Windows 11, primary monitor):** keep taskbar
replacement off. Build the binary above first, then quit Nex normally. In a
second PowerShell from the repo root run `./scripts/windows/test-appbar-peer.ps1`.
This creates a temporary highlight-colored top strip (24 DIP). Left-click it
to alternate between 24 and 48 DIP; right-click it to release and exit. It also
exits after five minutes. Neither admin rights nor a change to Explorer settings
is needed.

- [ ] Start Nex with its bar enabled while the temporary strip is already present.
      Both strips are visible without overlapping. Maximize a normal window:
      its title bar fits below both, with no additional empty strip.
- [ ] Left-click the temporary strip several times, pausing between clicks.
      Nex tracks the new edge without reopening the launcher or changing DPI.
      Open the clock popup; its controls still line up with its visible position.
- [ ] Right-click the temporary strip. Nex returns to its original edge; there
      is no gap or jitter after it settles. Quit Nex normally: the full original
      work area returns. A genuine fullscreen app still follows its existing
      policy; do this check **after** releasing the temporary test bar.
- [ ] Repeat with the opaque GPUI preview off (WebView). At 100/125/150% Nex's
      own strip remains 30/38/45 physical pixels. Taskbar settings stay unchanged.
      If a failure occurs, record the renderer, scale and which transition failed.

## Native menu bar design (CIQ-389)

The WebView **AppBar and Dock are feature prototypes**, not visual
specifications. Preserve working shell behavior, commands and recovery.
Design both native features for their jobs; do not carry forward a visual
defect or an interaction merely because it was present in the prototype.

The GPUI AppBar is a desktop menu, not a second launcher compact row.
The center is deliberately quiet. No permanent search field or boxes surround
the menus or status icons. The single 30-DIP reservation is unchanged.

- **Left:** the Nex mark and word open the system menu; Search opens the
  existing launcher; Sound opens the mixer; Display opens brightness and
  dock controls. Each named action uses the same plain 13-DIP title; the brand
  is the only left-side glyph. Confirmed mute appears as secondary “Muted”
  text on the Sound button. A real update adds “Update” with an optional
  version in the same secondary style. These details are never separate
  buttons. No fake File/Edit menus imply
  control of another application.
- **Right:** privacy indicators, network and Bluetooth, battery when present,
  then date and time. Battery combines a level meter with a percentage and a
  separate charging mark. The clock still opens the calendar and notifications.
  Sound and Display are not duplicated here.
- **Responsive:** below 1100 logical pixels the optional update version goes;
  at 820 and below only the date goes. The complete command set remains.
  The command and status runs share the full available width. If localized
  content still cannot fit, the existing fallback wins over clipped controls.
- **Interaction:** each popup opens beneath its actual GPUI button and stays
  within the screen edge. The menu highlight follows the host's open panel,
  including dismissal outside the bar; it is not a second open/close system.
  All six native popups share one ownership model. Position is cleared
  before returning to WebView. Popup material and glass self-reflection are separate
  changes; this branch tests the opaque strip, not material appearance.
- **Legibility:** menu text is 13 DIP, status artwork 15 DIP, and buttons are
  24 DIP high. Primary ink is nearly black on White, nearly white on Black.
  Opaque-theme fixtures check small-label/offline contrast of at least 4.5:1
  through hover and press, and primary labels at least 10:1.

**Local acceptance:** use the PowerShell steps above. The startup opt-out is
not full runtime isolation; see [testing.md](testing.md). Confirm the GPUI log first.

- [ ] At 100/125/150%, switch White and Black. At rest there is no Search
      pill or status tray background. Named commands use text without leading
      icons; system state uses the right-side glyphs and clock. Menu titles, date, icons and offline
      state are readable without hovering. The clock is visually distinct.
- [ ] From a blank editor open Sound, then Display: each opens under the
      **left edge of its own title**, not at the old right-hand control. The
      highlight moves to the active menu and clears on toggle/outside close.
- [ ] Click the Nex mark, Network, Bluetooth and clock. Right-side popups
      align to their own right edge and do not overflow the monitor. At 125%
      and 150%, first and last panel rows are clickable beneath the pointer.
- [ ] Search takes typed input immediately. All menus remain reachable on
      narrow displays. If available, observe mute, updates, charging and
      privacy status without forcing a system change; otherwise mark N/A.
- [ ] Clicking outside reaches the editor on the first click. Fullscreen and
      normal maximize still respect the bar policy; quitting releases the
      only reservation. With the preview flag removed, retained WebView
      menus open at their own original positions. Report theme, scale,
      menu and observed result for any failure.

## Opaque dropdown review

The six AppBar dropdowns use one reading order, with consistent headers,
grouped controls and a single scroll surface. Their color follows the saved
surface, not the strip's wallpaper sample. An unavailable brightness value
does not produce a pretend 0% slider.

Preserve fractional popup bounds through the physical window-region calculation
on White and Black so WebView2 can blend the curved edge. The real installed
region decides whether a corner click is outside. No new Acrylic or Glass
presenter is enabled by this change; the legacy fallback rectangles remain.

In Windows, start on White at 125%, open Nex and Calendar over a dark editor,
and verify both the edge and the first transparent-corner click. Spot-check
100% and 150% and another dropdown with a slider.
