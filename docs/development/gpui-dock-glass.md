# Dock ClassicUnfolded preview

This preview extends the approved Launcher refraction profile to the **native
Dock strip and its grouped-window chooser**, not to the taskbar, Launcher,
Settings, or AppBar. It does not change a default, register a startup entry,
or request a replacement lease. The two Dock faces keep their existing 16-DIP
rounded silhouette, z-order, input region, blank gap and shadow behavior.
The optical pass itself has no shadow outside the existing HWND.

## Local Windows acceptance

Use a **separate Windows test desktop/VM with generated content only** and no
private data visible in the foreground app. A live optical preview opens a
Windows Graphics Capture session for **that whole foreground window** while an
eligible Dock is visible. It never captures a monitor, desktop wallpaper, cursor,
Nex window or secondary window; Windows' capture indication stays on. Only the
two padded sheet crops enter the effects. Frame pixels stay on the GPU; only
a categorical text-ink vote per sheet is read back.

Quit Nex, extract the preview portable ZIP and run its UI from PowerShell:

```powershell
$env:NEX_SKIP_STARTUP_SYNC = '1'
$env:NEX_GPUI_DOCK_MATERIALS = 'allow-foreground-window-capture'
.\bin\NexUIProcess.exe
```

Turn on Windows transparency and use regular contrast. Choosing Glass without
the Dock flag yields clipped native Acrylic when the compositor accepts it, or
the normal readable solid face; it does not start capture. Windows must support
window capture with secondary windows disabled and verified; otherwise the preview
uses the normal native fallback. In Nex enable Dock and
select Glass, then maximize a normal app window filled with generated bright
and dark lines. The Dock flag does **not** turn on Launcher or AppBar capture.
Don't enable any capture switch on a normal/private workspace.

- [ ] At 100%, 125% and 150%, the Dock moves neither sideways nor vertically when its hover or right-click chooser opens. A single test line bends at each rim, not as a doubled stripe; the center is still clear and uncolored. The log for actual refraction is `Dock live Glass presented … source=external-window cursor=off`.
- [ ] Open the chooser while the strip crosses a dark patch and the chooser sits on a bright one, then change the patches. Expect readable ink per face, with no wallpaper or square background in the rounded corners, side bands, or gap. Move the mouse under or along the outside edge: no captured cursor should show up inside either face.
- [ ] Click through the gap/side margins into an empty editor. Outside clicks dismiss the picker, its buttons stay stationary on hover, and opening the chooser doesn't move the strip or activate a different app.
- [ ] Switch from the maximized test app to another with different sizing, to wallpaper, or cover part of the sampling area with another app. If a single verified foreground window cannot cover both padded crops, expect clipped Acrylic (native frost and normal Acrylic shadow), or a solid Dock when Windows disallows transparency. Never a screenshot of the old app. A fallback is not evidence of live refraction.
- [ ] Switch Glass → Acrylic → Black → Glass, auto-hide/reveal the Dock, cross monitors at different DPI, and leave a fullscreen test app. No blank/stale Dock and no taskbar behavior change. If separately testing replacement on a disposable session, Ctrl+Alt+Shift+F11 still restores Explorer.
- [ ] Quit, remove `NEX_GPUI_DOCK_MATERIALS`, and relaunch: the native Acrylic/solid fallback remains available and no Dock capture starts. The Launcher-only monitor flag cannot authorize the Dock. Quit and delete the preview when done.

For missing material, look for `Dock material=glass face=` in the Nex log.
`clipped-acrylic` means the native frost committed, not refraction; `solid`
reports either a pending cover, no qualified app or the applicable policy.
The Windows policy log and optical-worker error can additionally explain a
refusal. The capture log contains no title, source path or display pixels.

The GPU CI uses only generated test patterns. It checks the production
ClassicUnfolded strip/picker composition at 100%, 125% and 150%: independent
ink votes, antialiased rounded corners, clear gap, and clean removal of the
picker. It does not establish live DWM geometry, consent/cursor behavior
on a user session, display recovery, or physical pointer acceptance.

The 56-DIP strip uses a narrower, less saturated lens than the picker and
does not magnify the center as app groups change the width. Both retain the
same rounded outline and anti-aliasing. The synthetic WARP artifact includes
five width frames at each scale: the inherited launcher profile on top,
the Dock strip profile below. These are generated patterns, not live desktop
captures.
