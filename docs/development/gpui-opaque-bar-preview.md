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
