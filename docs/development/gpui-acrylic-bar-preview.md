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

The dropdowns have a separate reading palette. Black/White follows the explicit
surface; Acrylic and Glass follow Nex's saved theme, not the strip's sampled
wallpaper. While a native Acrylic dropdown is open, the existing popup-only
WebView2 host requests and verifies its own DWM transient-window backdrop. Its
rounded OS region clips both the backdrop and input; no extra window, shell
reservation, capture or CSS backdrop filter is involved. If that backdrop is
unavailable, the popup paints an opaque matching surface. Glass dropdowns use
this opaque themed fallback; this branch does not implement a popup lens.

## Local verification (Windows PowerShell)

Use Windows 11 22H2 or later with desktop composition, transparency effects on,
and the pointer away from the strip during handoff. Quit Nex normally first.
Use the startup opt-out in the launch below to protect the installed
startup entry. It does not isolate the rest of Nex's data or settings.
Use a disposable Windows account/VM if you need full isolation. Enable
Nex's top bar, select Acrylic, and leave Windows taskbar replacement off.

```powershell
cargo build --locked --release -p nex-ui --bin NexUIProcess --features nex/gpui-panel
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$exe = (Resolve-Path (Join-Path $target 'release\NexUIProcess.exe')).Path
$env:NEX_SKIP_STARTUP_SYNC = '1'
$env:NEX_GPUI_SPIKE_ONLY = '1'
$env:NEX_GPUI_ACRYLIC_BAR = '1'
$p = Start-Process -FilePath $exe -ArgumentList '--foreground' -PassThru
.\scripts\windows\check-gpui-acrylic-bar.ps1 -NexProcessId $p.Id
```

Tick each pass. For a failure, give the scale, Windows theme, step, and what
appeared instead.

- [ ] Verify that this run logged `native system acrylic frame; WebView serves popups only` in `%APPDATA%\Nex\logs\nex.log`. The read-only probe independently reports the expected DWM attribute and 30/38/45 physical-pixel height at 100/125/150%. Neither check alone proves blur.
- [ ] Move a contrasting, patterned window behind the bar. Details blur through the strip while its own text stays sharp; light/dark theme changes leave the clock and search readable. No second lens, sharp see-through hole, old text echo, or frozen screenshot.
- [ ] In Acrylic, open Nex menu, Network, Bluetooth, Sound, Display and Calendar over a contrasting patterned window. Each menu should blur the content beneath **its own bounds**, with crisp readable controls and no square corners, empty hit area or doubled strip. Start `.\scripts\windows\check-gpui-acrylic-bar.ps1 -NexProcessId $p.Id -Popup` then open a dropdown during the 12-second wait; this checks the popup's DWM attribute/region, not its visual quality.
- [ ] Test both saved themes. Calendar dates, status text and slider labels remain legible on each; explicit Black or White stays opaque even if the Windows theme is the opposite. Changing the wallpaper behind the strip does not flip dropdown ink.
- [ ] Open the clock/menu popup and click below it in another app. Its controls align at all three scales; dismissing it does not steal focus. No invisible strip consumes the click.
- [ ] Maximize a normal window, enter/exit genuine fullscreen, change scale and disable/re-enable the bar. The title bar respects a single reserve; content returns at the new scale and releases the edge when hidden.
- [ ] If convenient in a disposable account, turn Windows transparency off, then try Windows high contrast, restoring both settings afterward. In either case there is no transparent dropdown; menus and controls remain readable and usable. Otherwise mark these checks N/A. Black and White remain solid, Glass follows its existing path, and switching back to Acrylic can present again.
- [ ] Quit normally. Remove `Env:NEX_GPUI_ACRYLIC_BAR` and restart with Acrylic still selected. The original WebView bar/popup works; the probe no longer finds a native acrylic strip. The Windows taskbar setting was not changed by this preview.

CI exercises the compiled user entry point (`NexUIProcess --help`), material
matrix, generation/ownership policy, and native helpers. Real compositor
output, accessibility, power-saving behavior and interactive fullscreen/DPI
transitions require a Windows desktop.
