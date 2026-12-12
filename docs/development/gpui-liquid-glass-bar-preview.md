# Native Liquid Glass top-bar preview (CIQ-393 / #620)

This opt-in is for the top bar only. It draws the real strip lens (refraction,
dispersion, frost and rim) in the **lower DirectComposition target of the same
HWND** as the native controls. GPUI 0.2.2 uses the upper target, clears to zero
alpha and presents a premultiplied swapchain. The exact 30-DIP reservation
clips both layers. The bar remains non-activating; there is no new window,
AppBar, taskbar action or duplicator. The launcher, dock and popup renderer are
unchanged.

Frames come from the existing DXGI worker, not a screenshot taken by GPUI.
Only the negotiated strip is copied to its GPU texture. Sampling clamps at its
edges: no popup or adjacent band can enter the optical rim. The only CPU read
is its transient 16x16 contrast grid, at most four samples per second; nothing
is saved or sent. The native strip alone is excluded from screen capture; don't
use screenshots as evidence of the material. When the launcher is idle this
first slice uses the existing worker's conservative polling rate; it does not
claim video-rate glass or visual equivalence on every GPU.

The solid native controls stay painted until the old pane is parked, the
retained page is clipped below the strip, capture exclusion succeeds and the
lower target presents a fresh post-handoff frame for the same owner, token,
physical band, DPI and unrotated output. A static pre-handoff mirror is never
substituted. If no fresh image arrives during the handoff, fallback is expected.
No shader, disabled composition/refraction/transparency, high contrast, a
rotated/mismatched output, stale generation or device failure leaves the
existing WebView available. No flags are enabled automatically.

## Local verification (Windows PowerShell)

Use Windows 11 and the startup opt-out below. It protects the installed
startup entry, not the rest of the runtime. For full isolation use a
disposable Windows account/VM. Quit any existing Nex process normally. Enable the top bar, choose **Glass**, and keep
taskbar replacement off. Use a harmless moving test pattern for the first
handoff, not private information. Leave the pointer away from the bar initially.

```powershell
$env:CARGO_TARGET_DIR='G:\nex-target' # or another existing build drive
$env:CARGO_BUILD_JOBS='1'
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
if ($LASTEXITCODE) { throw 'Build failed' }
$env:NEX_SKIP_STARTUP_SYNC='1'
$env:NEX_GPUI_SPIKE_ONLY='1'
$env:NEX_GPUI_LIQUID_GLASS_BAR='1'
$exe=Join-Path $env:CARGO_TARGET_DIR 'release\NexUIProcess.exe'
& $exe --foreground
```

- [ ] The log for **this launch** in `%APPDATA%\Nex\logs\nex.log` says
  `native liquid glass frame; WebView serves popups only`, not merely
  `strip glass live=true`. At 100/125/150%, the 30/38/45 physical pixel strip
  fills its reserved edge, with no tint/shadow covering the title bar below.
- [ ] Move a harmless patterned window behind the strip. Its high-contrast
  detail bends along the thin edge; the bar's own clock, text and icons stay
  sharp, readable and undoubled. Try a light then dark backdrop.
- [ ] Open the clock and menu; popups stay aligned, clicks outside reach the
  application under the bar, and focus is not stolen. Open/close the launcher.
- [ ] Enter/leave genuine fullscreen, change DPI or monitor, and turn the bar
  off/on. No leftover surface or duplicate reserve; an unsupported output
  keeps the fallback. Black/White and Acrylic aren't opted in by this flag.
- [ ] Quit, set `$env:NEX_REFRACT_LAB='0'` and restart. The Glass preview never
  claims a shader frame, and the fallback remains usable. Remove that variable
  and `Env:NEX_GPUI_LIQUID_GLASS_BAR`, restart: the normal Glass path is back.
  No taskbar setting or capture policy on other windows changed.
- [ ] Optional synthetic Windows check (no desktop capture):
  `cargo test --locked -p nex --lib --features gpui-panel gpui_native_lens`.
  This uses generated pixels and WARP; it does not verify the user's compositor.

For a failure note the step, scale, whether the material frame log appeared,
and what you saw. See also Microsoft's [DirectComposition layer order](https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd).
