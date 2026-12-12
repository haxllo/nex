# Capture-free AppBar Glass (CIQ-351 / #524, CIQ-393 / #620)

The WebView prototype bent its own clock and icons. The first native preview
still sampled a completed monitor image: a capture-exclusion request and a
new pixel timestamp did not prove that image contained *only* the backdrop.
Making the capture black or sampling one row below the strip are not fixes.

The bar now uses a Windows compositor **host backdrop**. An input-transparent,
nonactivating material HWND is sized to the exact reserved strip and ordered
immediately below the lower of the GPUI strip and the WebView popup presenter,
even when a popup raises the page. Windows supplies its backdrop *before* this
window or either foreground is drawn. Both WebView and GPUI use that one
material. There is no second AppBar, monitor capture, readback, shader sampling
of nearby screen space or capture exclusion for the bar. The launcher's HLSL
shader and the dock are unchanged.

This is a **new optical treatment**, not a port of the HLSL shader: the center
stays registered to the live desktop. A 6-DIP curved lip on each horizontal edge
uses three continuous affine segments per edge; a theme wash sits behind the
ink. It does **not** reproduce the old dispersion/frost shader. The material is
revealed only after the legacy pane has retired, DWM accepts the backdrop,
the effect graph is ready, and the compositor commit completes. If unavailable
(high contrast, disabled transparency/refraction, unsupported compositor or
target), the bar uses its solid themed surface. It does not resume feeding
its own controls to the old lens. CIQ-397 extends this treatment to an open
Glass dropdown on its own fitted, rounded surface, behind the original controls.
The four outside edges refract; its center is unshifted. Registration of the
strip does not authorize the page to clear a menu: the exact dropdown bounds
and a separate committed material are required. Until then the menu stays
solid. Acrylic dropdowns use the separate Acrylic path.

## Local verification (Windows PowerShell)

Use Windows 11, enable the top bar, choose **Glass** and keep taskbar
replacement off. Quit Nex normally. From this branch:

```powershell
$env:CARGO_TARGET_DIR='G:\nex-target' # or an existing build drive
$env:CARGO_BUILD_JOBS='1'
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
if ($LASTEXITCODE) { throw 'Build failed' }
$env:NEX_SKIP_STARTUP_SYNC='1'
$env:NEX_GPUI_SPIKE_ONLY='1'
$env:NEX_GPUI_LIQUID_GLASS_BAR='1'
$exe=Join-Path $env:CARGO_TARGET_DIR 'release\NexUIProcess.exe'
& $exe --foreground
```

The startup flag skips automatic startup-entry synchronization, not the entire
runtime; use a disposable account/VM if full isolation is needed.

- [ ] With the pointer away, the log contains **both**
  `compositor lens committed below foreground` and
  `native compositor lens frame; WebView serves popups only`.
  `strip glass live=true` is not evidence. The clock and icons appear once.
- [ ] In another PowerShell, run
  `./scripts/windows/show-appbar-lens-pattern.ps1`. The moving diagonal bars
  continue behind the strip at their actual position. Only the thin rims bend:
  no full-height shift, frozen frame, black rectangle, or reflection of Search,
  time, or hover highlights. Press Escape in the test pattern window to close.
- [ ] With the pattern moving, alternately open menu, clock and device dropdowns.
  Use `./scripts/windows/show-appbar-lens-pattern.ps1 -Popups` to extend stripes
  below the bar. Expect `compositor lens committed below rounded popup`.
  The four rims bend moving stripes, not menu labels, and the center stays in
  place. Close/switch before a commit: no transparent flash or left-behind pane.
  Only one set of controls remains visible; check popup anchoring, Escape,
  outside clicks and the top edge of the app below. Repeat in Light and Dark.
- [ ] Repeat at 100/125/150% (30/38/45 px); enter/leave fullscreen and disable/
  enable the bar. No extra reservation, ghost hit target or stale position.
- [ ] Quit, remove `Env:NEX_GPUI_LIQUID_GLASS_BAR` and restart: the WebView
  foreground uses the same clean underlay, not displaced WebView text.
- [ ] With Glass selected, set `$env:NEX_REFRACT_LAB='0'` and restart. Expect
  the solid reading surface, not frozen or reflected content. Remove the
  variable to restore the preview. Also check Windows transparency off/high
  contrast, restoring your settings afterward.

On failure note the scale, theme, log line, whether the pattern itself moved,
and whether the duplicate was a Nex glyph or part of the background.

Windows references: [host backdrop](https://learn.microsoft.com/en-us/uwp/api/windows.ui.composition.compositor.createhostbackdropbrush),
[Win32 window attribute](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/ne-dwmapi-dwmwindowattribute),
[composition effects](https://learn.microsoft.com/en-us/windows/apps/develop/composition/composition-effects).

### AppBar dropdown interaction and reading order

These six panels share one visual language across White, Black, Acrylic and
Glass: a title and optional value, left-aligned commands and labels, trailing
state, and quiet group dividers. The popup owns vertical scrolling so a long
device or notification list cannot trap the wheel above the next section.
The Glass receipt and forced-colors fallback remain authoritative.

Nex is a command menu; arrow keys, Home and End move its focus without
activating a command. Its game-mode row keeps focus when the host updates
its checked state. The other five panels are dialogs; ranges keep their
native arrow keys. A native strip mouse open must not grab desktop focus.
The Display panel shows an unavailable explanation instead of a 0% slider
when Windows returns no brightness reading.

For a **synthetic Chromium check** without starting Nex, set
`PLAYWRIGHT_MODULE` to a local install of `playwright-core` or `playwright`,
and run `node tests/smoke/appbar-popups.cjs`. It launches installed Edge by
default; set `CHROMIUM_PATH` for a different Chromium executable. The check
opens the actual page against synthetic host state; it cannot test the Windows
compositor, OS hit regions, or desktop focus.

### When Windows rejects the lens

Windows may reject a transformed backdrop brush (for example, `0x80070057:
Backdrop brushes cannot be transformed`). That is an optical failure, not a
failure of the GPUI AppBar. With the Glass preview enabled, keep a readable
solid native strip and the same themed controls after the ordinary verified
first frame. The log reads `native solid Glass fallback presented; WebView
serves popups only`. That line does **not** pass the refraction test. Do not
reuse a desktop capture that contains the foreground just to make Glass show.
