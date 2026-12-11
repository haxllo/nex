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

```powershell
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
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

## Opaque strip styling (CIQ-389)

Reference: the shipped `bar.html` with its own CSS, JS and embedded Inter
font, rendered in Chromium with a synthetic clock/status profile. At a
1920-physical-pixel width on Black and White, 100/125/150% gave logical
widths 1920/1536/1280. The 220 × 18 DIP Search control was exactly centered
at all three scales; at 800 DIP it measured 85 × 18. The small radius and
outer column gap both resolve to **6 DIP**, not the standalone CSS fallback
of 8. Each 18 × 18 status target centers 12 × 12 artwork. These are
WebView reference measurements, not native Windows screenshots.

GPUI uses the launcher's bundled Inter and tabular digits on the right;
turning a minute must not shift the controls. It deliberately uses more
contrast than the legacy faint styles: small secondary text reaches 4.5:1
on both opaque surfaces, including Search hover/press. Dimmed status glyphs
are still interactive and legible; mute has a slash instead of looking like
a missing endpoint. A low discharging battery changes colour at 20% or
below; a charging device keeps its neutral label. Privacy indicators are
orange/green; the update dot is neutral so it cannot read as camera use.

**Windows visual check:** use the PowerShell build/run instructions above;
confirm the native-presented log before comparing. Record the mode, DPI
and affected control alongside any unchecked item.

- [ ] On Black and White at 100%, 125% and 150%: Nex, Search and clock share
      one visual centre line; characters, icons and corners are not clipped.
      Search is screen-centred. Hover and hold Search, then move out before
      release: the fill/outline responds without moving the label or icon.
- [ ] Hover an available and an offline status control. The target responds
      right out to its edges; an off device still reads as off. Open Nex,
      network, Bluetooth, sound, display and clock: each opens its own popup.
      Click an uncovered part of Notepad below it: the first click works.
- [ ] If convenient, compare speaker mute/unmute, an already-low laptop, or
      an already-present update; check the cues described above. Mark unavailable
      states N/A; do not drain a battery or trigger an update for this test.
- [ ] At a narrower width, the date drops first and the time remains visible.
      With a long locale/date or crowded right end, no target is half-painted:
      the existing WebView fallback is intentional when the lane cannot fit.
- [ ] Quit; remove the opaque preview flag and restart. The original WebView
      strip, launcher and Windows work area behave as before.
