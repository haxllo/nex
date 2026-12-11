# System acrylic for the GPUI top bar (CIQ-394 / #621)

The opt-in strip uses Windows 11 Desktop Acrylic (DWM's transient-window
backdrop), not a translucent fill or an imitation of Nex's WebView shader.
There is no new capture session, screenshot, popup renderer, AppBar registration,
taskbar lease, or change to the launcher/dock materials. Windows controls the
final blur, tint and power-saving behavior; this is **not** a claim of identical
pixels to the previous Acrylic theme.

The native strip first paints a solid, usable frame. Its themed backdrop must
be accepted and read back on its own non-activating, DirectComposition HWND.
After the normal popup/geometry handoff, the worker destroys its old strip
companion on the creating thread. A generation-bound lease prevents another
companion from being created. Only after that acknowledgment does GPUI omit its
root fill. Until then the root is solid, never an unpainted hole. Unsupported
compositors, size/owner changes, unresponsive presenters, or a lost backdrop
return ownership to the existing WebView. Windows high contrast or disabled
transparency disqualifies the **native** preview; accessibility of the pre-existing
fallback is tracked separately.

## Local verification (Windows PowerShell)

Use Windows 11 22H2 or later with desktop composition, transparency effects on,
and the pointer away from the strip during handoff. Quit Nex normally first.
For a PR build, run this in a disposable Windows account/VM, not your
installed-app account: normal Nex startup synchronizes the current user's
Windows Run entry to the binary and preference in use. A temporary APPDATA
folder does **not** isolate that entry. Enable Nex's top bar, select Acrylic,
and leave Windows taskbar replacement off.

```powershell
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$exe = (Resolve-Path (Join-Path $target 'release\NexUIProcess.exe')).Path
$env:NEX_GPUI_SPIKE_ONLY = '1'
$env:NEX_GPUI_ACRYLIC_BAR = '1'
$p = Start-Process -FilePath $exe -ArgumentList '--foreground' -PassThru
.\scripts\windows\check-gpui-acrylic-bar.ps1 -NexProcessId $p.Id
```

Tick each pass. For a failure, give the scale, Windows theme, step, and what
appeared instead.

- [ ] Verify that this run logged `native system acrylic frame; WebView serves popups only` in `%APPDATA%\Nex\logs\nex.log`. The read-only probe independently reports the expected DWM attribute and 30/38/45 physical-pixel height at 100/125/150%. Neither check alone proves blur.
- [ ] Move a contrasting, patterned window behind the bar. Details blur through the strip while its own text stays sharp; light/dark theme changes leave the clock and search readable. No second lens, sharp see-through hole, old text echo, or frozen screenshot.
- [ ] Open the clock/menu popup and click below it in another app. Its controls align at all three scales; dismissing it does not steal focus. No invisible strip consumes the click.
- [ ] Maximize a normal window, enter/exit genuine fullscreen, change scale and disable/re-enable the bar. The title bar respects a single reserve; content returns at the new scale and releases the edge when hidden.
- [ ] In the disposable account, turn Windows transparency off and back on. No native acrylic frame while it is off; fallback controls remain usable. Black and White remain solid, Glass follows its existing path, and switching back to Acrylic can present again.
- [ ] Quit normally. Remove `Env:NEX_GPUI_ACRYLIC_BAR` and restart with Acrylic still selected. The original WebView bar/popup works; the probe no longer finds a native acrylic strip. The Windows taskbar setting was not changed by this preview.

CI exercises the compiled user entry point (`NexUIProcess --help`), material
matrix, generation/ownership policy, and native helpers. Real compositor
output, accessibility, power-saving behavior and interactive fullscreen/DPI
transitions require a Windows desktop.
