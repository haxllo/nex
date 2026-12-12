# Native opaque top-bar preview (CIQ-365)

With a GPUI-only launcher, an enabled **Black or White** desktop bar, and
`NEX_GPUI_OPAQUE_BAR=1`, GPUI can present the 30-DIP strip. This does not
enable Windows taskbar replacement, hide Explorer, or migrate the popup
panels. Without the preview switch, without GPUI, on acrylic/glass, or on an
unusually narrow monitor (<680 logical pixels), the original bar remains. A status cluster that cannot
fit its lane also stays on WebView rather than hiding a control.

The original AppBar HWND keeps the **single shell reservation** and WebView2
still supplies the menu, network, Bluetooth, sound, display/Focus and calendar
panels. When native is active that HWND's region is empty when closed; only
the measured popup below the strip becomes hittable. The native strip is a
separate non-activating tool window, not another reservation. Search and
Updates use the original host actions. Status is a bounded projection of
the existing host reading, not a second poll of Windows. Date/time reuse the
page's locale formatters; no device identifiers or notifications are passed
into the native renderer.

A replacement starts cloaked. The owner checks its generation, device-pixel
client size/DPI, a completed content frame, and the six-route popup bridge
before switching. Failure, timeout, fullscreen, disable, display/scale changes
and launcher loss cannot make a late frame replace the fallback. Existing
popup actions remain host-authoritative. Look for the diagnostic
`[nex][bar] native opaque strip presented; WebView serves popups only`:
a working fallback in the same place is **not** evidence that GPUI rendered.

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

- [ ] On first show there is one strip, no empty/doubled reserve. Confirm the native-presented diagnostic. At 100/125/150% the top reserve is 30/38/45 physical pixels; Search stays centered. At 820 logical pixels or narrower the date is omitted.
- [ ] Type a few letters in a blank Notepad document. Without focusing Nex intentionally, click each of Nex menu, network, Bluetooth, sound, display and clock/calendar. Exactly one correct popup appears. At 125% and 150%, its first and last rows are clickable at the painted position below the strip, not one strip-height above or below.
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

## Native bar design (CIQ-389)

The original WebView bar is a feature reference, not the visual target. The
native strip keeps one 30-DIP row and aligns three zones:

- **Nex and updates, left.** Versions stay with the update action on wide
  displays, with a concise update label at lower widths.
- **Search, center.** A quiet, centered pill grows from 96 to 148 to 184 DIP
  with more space. The two side lanes stay equal regardless of active devices.
- **Status and time, right.** Privacy dots are isolated indicators. Network
  and Bluetooth share a soft group, Sound/Display/Battery share a second group,
  and a short divider separates the clock. The time is the strongest text on
  this side; the date recedes and drops on the narrowest layout.

Targets are 22 DIP high and status icons have 24-DIP-wide buttons. Muted audio,
unavailable devices, charging, and low discharging battery remain distinct.
Black and White use the same hierarchy; the contrast tests check the grouped
surface as well as the Search hover/press fills. No command, AppBar reservation,
popup route, or material changes. When long locale labels cannot fit, use the
existing WebView fallback instead of clipping an interactive control.

**Local acceptance:** use the PowerShell steps above. The startup opt-out is
not full runtime isolation; see [testing.md](testing.md). Verify the GPUI log first,
then mark passes at 100%, 125% and 150% for Black and White:

- [ ] Nex and updates read as one left-side area; Search remains exactly
      centered when the update label, battery, or privacy indicators appear.
- [ ] Network/Bluetooth read as one group; Sound/Display/Battery as another.
      The date/time is easy to pick out without using a loud third pill.
- [ ] Individual buttons have clear hover and pressed states. Group
      backgrounds, gaps and the clock divider cannot open a popup.
- [ ] Open each existing popup; it aligns with the strip and does not steal
      focus. The first click outside reaches a blank editor underneath.
- [ ] The date drops at narrow widths; no text or hit target is visibly cut.
      The reserved height is unchanged. Removing the preview flag returns
      the WebView bar.
- [ ] Mark unavailable battery, update or privacy states N/A rather than
      forcing system changes. Note the theme, scale, and control for a failure.
