# Native AppBar (CIQ-402 / CIQ-365)

## One renderer per build

Enable **AppBar** (`bar_enabled`, still off by default). A **GPUI build**
uses the native strip and all its menus without a renderer flag. It does not
compile the old AppBar presenter, register its HTML, CSS or JS routes, start
its WebView, or create a backing glass pane. There is no mixed handoff.
The launcher, Settings and dock can still use WebView2. The feature-off
build, including the current packaging path, keeps its compatibility page
in `bar/legacy.rs`; it cannot be selected as a runtime fallback in GPUI.

**Acrylic (CIQ-394 / CIQ-396).** Choose Acrylic in Settings. On Windows 11
22H2 or newer, the strip and each dropdown independently request
[Desktop Acrylic](https://learn.microsoft.com/windows/win32/api/dwmapi/ne-dwmapi-dwm_systembackdrop_type)
on their own HWND. No material flag or restart is required. GPUI removes
its opaque fill only after checking DirectComposition, Windows transparency
and contrast settings, and reading back the transient backdrop and light/dark
mode on the same window. Windows controls the actual blur. If setup fails
Nex keeps native controls on a solid surface. No screen capture or second
renderer is involved.

A live material switch first paints an opaque strip, then changes the
backdrop on the next frame. Existing menus close on a material or system
policy change, even when the fallback colors are identical. The existing
heartbeat checks the live strip's DWM attributes. Black and White remain
opaque. Glass on the native AppBar is still solid, not an Acrylic substitute.

**Runtime ownership.** By default the AppBar shares the native launcher's
GPUI application and never quits it. Compare mode also shares the loop.
Loss of a shared loop cannot start a duplicate application.
With the launcher rolled back to WebView (`NEX_GPUI_SPIKE_ONLY=0`), a native
AppBar or Dock starts a dedicated application on demand. GPUI 0.2 on Windows
quits when its last platform window closes. A hidden, unfocused 1×1 lifetime
window keeps the dedicated loop available across fullscreen and disable/re-enable.
It never registers with the shell, paints a visible surface or receives user
input. Quitting disconnects that loop.

The edge HWND has an empty input region, no popup room and no page.
Preparing the GPUI window does not reserve desktop space. After the
correctly sized frame, the owner acquires one shell edge and checks the
committed physical band again before uncloaking. If the Shell moved it,
Nex releases the edge and requests a new frame at the corrected position.
A missing bridge, rejected reservation, unusable layout (including widths below 680 DIPs), viewport loss,
stale renderer heartbeat or failed popup releases the edge, revokes
input and retries with backoff. Fullscreen is a normal release; on return
Nex asks for a fresh frame without failure backoff. Disabling or quitting
drops the owner. Only a currently verified visible frame is advertised.

**Tray restores and edge loss.** A maximized window may keep a caption or
resize frame but omit standard system-menu styles. Monitor coverage alone
does not make such a window fullscreen. A borderless fullscreen surface
can still keep its maximized flag. Independently, the visible native owner
checks that its monitor's work area excludes the actual strip. Two failed
samples at least 250 ms apart trigger a single reassertion of the existing
AppBar lease, even if the shell proposal is unchanged. A moved band needs
a new frame. A persistent overlap releases the reservation and retries
with backoff; Nex never moves another application's window.

**Shell safety.** A native top bar never authorizes Explorer replacement.
Use **Settings → General → Desktop → Dock** for independent, guarded
replacement on a single display. The comparison override
`NEX_APPBAR_DOCK_PREVIEW=1` keeps Explorer. Clear the old
`NEX_GPUI_NATIVE_BAR` and `NEX_GPUI_OPAQUE_BAR` flags for normal tests;
neither selects the AppBar renderer. Only the former affects eligibility
of an old, pre-switch taskbar preference.

### Control Center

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

Stop Nex normally and enable AppBar. Keep taskbar replacement off and
use an account without private notifications. In a fresh PowerShell:

```powershell
$env:CARGO_TARGET_DIR = 'G:\nex-target'
$env:CARGO_BUILD_JOBS = '1'
cargo build --locked --release --no-default-features -p nex-ui --bin NexUIProcess --features nex/gpui-panel
if ($LASTEXITCODE) { throw 'Build failed' }
$env:NEX_SKIP_STARTUP_SYNC = '1'
'NEX_GPUI_SPIKE_ONLY','NEX_GPUI_SPIKE','NEX_GPUI_NATIVE_BAR','NEX_GPUI_OPAQUE_BAR',
'NEX_APPBAR_DOCK_PREVIEW','NEX_GPUI_NATIVE_DOCK' | ForEach-Object {
    Remove-Item "Env:$_" -ErrorAction SilentlyContinue
}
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
- [ ] Over a patterned background select Acrylic. Look for both
      `strip: DWM Desktop Acrylic accepted` and (after opening a menu)
      `dropdown: DWM Desktop Acrylic accepted`. These lines establish setup,
      not appearance. Check live frost with sharp text/icons on the strip,
      Nex, Calendar, Controls and its detail pages. No opaque inner panel,
      jagged corners, repeated foreground icons, or stray rectangle.
- [ ] Without restarting, try Acrylic → Glass → Black → White → Acrylic,
      including while a menu is open. Glass and the opaque choices are solid
      on the AppBar. Old menus close and reopen in the new style. At 100%,
      125% and 150% check the first outside click and keyboard navigation.
- [ ] If practical test light/dark changes and Windows transparency off/on.
      With transparency off, high contrast, or unsupported hardware expect
      `Acrylic unavailable; solid native surface` and legible controls. No
      WebView fallback, restart, or new shell reservation.
- [ ] Fullscreen and exit twice. Each time the bar disappears and returns
      once. A normal maximized window stays below the strip. Disable/re-enable,
      then quit normally: no invisible click target, gap or extra reservation.

- [ ] With no flags expect the `shared launcher loop` log and native search.
      Restart with just `NEX_GPUI_SPIKE_ONLY=0`: expect the `dedicated desktop loop`
      log, WebView search and the same AppBar. With either launcher, typing
      immediately after Search should work.
- [ ] With that rollback, start with AppBar and Dock off, then enable, disable
      and re-enable AppBar. No dedicated loop is created before either surface
      needs it. Re-enabling must not add another edge, launcher, or visible window.
- [ ] In a disposable Windows profile only, verify an inherited hide
      preference alone cannot hide Explorer. Comparison dock (`=1`) keeps
      Explorer. Check explicit replacement separately using the
      [dock recovery checklist](gpui-migration.md#appbar-and-dock-migration-ciq-365).
      No taskbar setting changes are needed for the normal visual check.

- [ ] Maximize a tray app, close it to the notification area, and reopen it
      there several times. Compare with ordinary minimize/restore. The
      title bar should be usable below Nex. On a single display with no
      other top-edge bars, the work area starts 30/38/45 physical pixels
      below the monitor top at 100/125/150%. Check true F11 and back, too.
      If the fault recurs, distinguish `fullscreen; native edge released`
      from `work area overlaps the native strip` in the AppBar log; report
      only the relevant event and the work-area offset, not window titles.

### Native menu contracts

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

The strip starts cloaked. The full 30-DIP strip must be client pixels,
not a title bar. The owner requests a paint with a valid clock, corrects a
stale viewport once and waits for a later platform turn to confirm identity,
DPI and exact native geometry. The shell owner is invisible to input, and
popup windows reserve no space. The Windows CI asset test exercises the
real protocol handler in both builds. The synthetic region test never
shows a window or registers a shell AppBar. Neither proves live focus,
work-area or display behavior.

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
