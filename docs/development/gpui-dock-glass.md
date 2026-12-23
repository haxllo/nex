# GPUI Dock Liquid Glass

Select **Liquid Glass**, then open **Settings → Appearance** and enable
**Allow display capture for Dock Glass**. Save and close Settings. This choice
is off by default; it is separate from selecting the material and is not
granted by any old Dock environment variable.

Before the first accepted frame of a show is presented, its crop is checked
on the GPU; an all-black placeholder frame from a freshly started capture is
discarded and the source refreshed (up to twice) instead of painting a black
Glass sheet until the desktop next changes. While the Glass Dock is visible,
Windows Graphics Capture samples the display on which the Dock is placed. Nex asks Windows for borderless capture,
disables cursor capture, processes padded Dock/picker crops on the local GPU,
and does not record or send frames. The Dock excludes itself from capture,
and the worker declines overlapping Nex windows unless Windows confirms
their exclusion. Other applications' exclusions and protected content are
honored by Windows. Unsupported capture, privacy or compositor policy falls
back to Acrylic (solid when Windows transparency is unavailable). Turning
the setting off or hiding the Dock stops the session.

Dock app icons are theme-aware where the app ships paired variants: the
dark-surface glyph (`altform-unplated` or a vendor's dark icon file) is used
on dark ink/adaptive dark Glass, and the light-surface glyph
(`altform-lightunplated` or vendor light icon file) on light ink. Unpaired
icons keep their single asset.

The strip, picker, Launcher and AppBar dropdowns share the Liquid look: the
backdrop is read slightly magnified (`LIQUID_ZOOM`, 1.05) and softened with a
subtle uniform blur (`LIQUID_BLUR`, 2 CSS px sigma) applied from the crop's mip
pyramid before displacement and kept even to the edge, so all glass windows
match and the result stays well short of Acrylic frost (18 CSS px). Text and
icons drawn by the window itself stay crisp; only the refracted backdrop is
softened and zoomed a little, and the rim bend remains visible.

The display source survives foreground changes on the same strip. Hovering
a grouped icon for 140 ms opens the picker. Moving off or pressing the icon
cancels the pending hover. Explicit right-click remains immediate. An
in-place resize also morphs the lens shoulder width and optical corner radius
from the previous sheet's values over about 160 ms instead of snapping. The
optical corner radius stays close to the true contour radius (max(r, 24 DIP))
and short sheets keep a flat middle, so corners carry one continuous curve
with no straight seam inside them and no horizontal divide across a short
strip; the rim sheen fades over a few pixels instead of a hard hairline.

A geometry change while the surface is live does not stop the capture or the
composition target. The Dock publishes the new plan and pokes the worker, the
same worker builds new crops and resizes its swapchain, and the acknowledged
strip receipt stays live throughout, so a resize or a picker no longer falls
back to solid while the lens re-clips. The worker keeps a GPU copy of the last
accepted desktop frame, because Windows emits no new captured frame while the
desktop is static and the hovering Dock is excluded from capture: a picker
opening or closing on a still desktop is re-clipped and presented from that
retained image right away instead of waiting for an unrelated screen change.
While the replacement is composed the finished frame stays registered to the
same screen pixels (a temporary DirectComposition visual offset equal to the
window's move), so a window that grew upward for a picker never shows the old
frame in the wrong place. A picker plane that just appeared gets its own
receipt; a pending live sheet (first reveal, picker plane just appeared)
paints nothing until its verified frame and scene-voted ink land together, so
there is no scrim flash, guessed foreground ink or Acrylic flash while a
worker restarts. On reveal a placement-only decline (window not yet granted)
is treated as pending Glass rather than an Acrylic fallback, so no clipped
Acrylic layer or exterior shadow commits on the way back from hidden, and the
worker starts in the same draw when no Acrylic layer holds the lower target.
Changing display, DPI, consent, capture exclusion or window identity still
retires the whole show.

Opening or closing an app animates the strip width and its app slots over a
160 ms ease-out transition, and a closed app's icon fades out where it was —
on Solid, clipped Acrylic and live optical Glass alike. The window holds the
larger pre-transition strip until the transition settles; the clipped Acrylic
sheet follows the drawn strip on every frame, while live Glass re-clips its
sheet in place on each sampled width from the retained backdrop frame so no
fallback frame appears. The picker content settles over 160 ms ease-out on
open and group switches, and dock button presses get a short active fade. The
transitions honour the Windows "Show animations in Windows" setting and are
skipped when it is off.

Right-clicking a running app opens the same panel promoted to its action menu:
the window list gains hover-revealed close buttons, followed by **Minimize**
and **Close window** for a single-window app, or **Minimize all** and **Close
all windows** for a group. Hovering a grouped icon keeps the
lighter window picker; right-click on the already-open hover panel promotes it
in place and grows the sheet for the action rows.

## Verification

- Confirm real bend initially over a maximized generated pattern, then with a
  small source window above the Dock so it does not cover the lens.
- Compare a desktop pattern and overlapping windows, 100%, 125%, and 150%
  scaling, and moving across display geometries where Dock is supported.
- Turn the setting off or switch materials; no new optical frame should
  present, and any visible capture indicator must stop after the window is hidden.
- Verify the Dock, picker gap, taskbar restoration shortcut, and Aero
  transparency behavior still work. Comparison mode retains Explorer and
  is for testing, not required to use Glass.
- Open and close an app with Acrylic selected: the strip resizes smoothly and
the closed icon fades out; the background must stay frosted throughout, with
no opaque frame.
- Hover a grouped app and right-click a single app: the picker opens and
closes without the Dock flashing black or the solid fill; the strip keeps its
live lens and stays in the same screen position across an app opening or
closing and across a picker opening or closing, including on a still desktop
where no new display frame arrives.
- With the setting on, open and close an app and watch the log: it should not
report `face=solid` for those updates, only for a fresh reveal or a settings
or display change.
- A packaged Windows smoke test must report
  `Dock live Glass presented … source=display-backdrop cursor=off`.
  A shader-only fixture or Acrylic is not evidence of live refraction.

This choice only controls the Dock and its picker. The Launcher and AppBar
dropdowns run on the same live engine (`refraction/live.rs`) with their own
switch and sheet size: the Launcher is one full-window 16-DIP sheet, and a
dropdown is one full-window 16-DIP sheet styled with the Launcher's
typography, spacing and monochrome tokens, whose display-capture padding is
clamped inside the work area so the AppBar strip is never sampled. See
[overlay-and-glass.md](overlay-and-glass.md). No release or default capture
enablement.
