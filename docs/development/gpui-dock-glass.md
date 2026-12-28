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
disables cursor capture, processes the padded Dock surface crop on the local GPU,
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

The open right-click menu and the Dock strip are one silhouette, not two
touching sheets: a single union-shaped sheet spans the window, with the menu
at the fixed width of a Dock holding two running apps plus All apps (163 DIP
at 100%, derived from `model::strip_width(2)`) centered above the strip and no
gap between them. The Dock stem meets the wider strip with concave fillets
(top-hat outline) and one shared outer border/rim; when the strip is narrower
than the menu the fixed-width menu overhangs and centers above it. Independent
sheets still may not touch or overlap. The GPUI content path, Win32 hit region,
Acrylic clip, exterior shadow and Glass shader all read the same union
geometry, so the Dock strip keeps its width, position and icon layout while
the menu opens or is promoted in place.

The menu and strip vote separately for foreground ink, sampling only their
own visible bounds. The same glass pixels and outer rim are rendered once:
neither vote splits or recolors the glass at the junction.

The signed distance comes from the exposed contour, not the minimum of
two touching rounded boxes (which would drop to zero across the neck).
Each shoulder splits its available width evenly between the inward and
outward arcs, up to the Dock radius. Glass coverage, subpixel samples and
rim lighting use this same contour. The bend stays bounded by strip height
and the local turn radius rather than growing with the menu height.

A geometry change while the surface is live does not stop the capture or the
composition target. The client fits the largest current group plus its action
rows, with the unused space excluded from the window region. Opening, closing
and promoting a picker change the crop without moving the HWND or resizing
either swap chain. With animations enabled the top edge travels up to 12 DIP
over 160 ms while the strip stays pinned; reversing samples the current height.
The worker retains the strip receipt as it re-clips. A placement-only decline during a transient window resize keeps the
existing live show rather than stopping it; only a change of display, DPI,
consent, capture exclusion or window identity retires the whole show. The
worker keeps a GPU copy of the last accepted desktop frame, because Windows
emits no new captured frame while the desktop is static and the hovering Dock
is excluded from capture: a menu opening, closing or growing on a still
desktop is re-clipped and presented from that retained image right away
instead of waiting for an unrelated screen change. While the replacement is
composed the finished frame stays registered to the same screen pixels (a
temporary DirectComposition visual offset equal to the window's move), so a
window that grew upward for a menu never shows the old frame in the wrong
place. A pending live sheet (first reveal) paints nothing until its verified
frame and scene-voted ink land together, so there is no scrim flash, guessed
foreground ink or Acrylic flash while a worker restarts. On reveal a
placement-only decline (window not yet granted) is treated as pending Glass
rather than an Acrylic fallback, so no clipped Acrylic layer or exterior
shadow commits on the way back from hidden, and the worker starts in the same
draw when no Acrylic layer holds the lower target.

Opening or closing an app animates the strip width and its app slots over a
160 ms ease-out transition, and a closed app's icon fades out where it was —
on Solid, clipped Acrylic and live optical Glass alike. The window holds the
larger pre-transition strip until the transition settles; the clipped Acrylic
sheet follows the drawn strip on every frame, while live Glass re-clips its
sheet in place on each sampled width from the retained backdrop frame so no
fallback frame appears. The menu content settles over 160 ms ease-out on
open and group switches, and dock button presses get a short active fade. The
transitions honour the Windows "Show animations in Windows" setting and are
skipped when it is off.

Right-clicking a running app opens the same unified panel promoted to its
action menu: the window list gains hover-revealed close buttons, followed by
**Minimize** and **Close window** for a single-window app, or **Minimize all**
and **Close all windows** for a group. Hovering a grouped icon keeps the
lighter window picker; right-click on the already-open hover panel promotes it
in place and grows the combined sheet for the action rows.

## Verification

- Confirm real bend initially over a maximized generated pattern, then with a
  small source window above the Dock so it does not cover the lens.
- Compare a desktop pattern and overlapping windows, 100%, 125%, and 150%
  scaling, and moving across display geometries where Dock is supported.
- Turn the setting off or switch materials; no new optical frame should
  present, and any visible capture indicator must stop after the window is hidden.
- Verify the Dock, the unified right-click menu silhouette, taskbar
  restoration shortcut, and Aero transparency behavior still work. Comparison
  mode retains Explorer and is for testing, not required to use Glass.
- Right-click with 0, 1, 2 and 4+ running apps, on Glass, Acrylic and Solid,
  with auto-hide on and off: the menu keeps one shared outline with no gap or
  flash, centers above the strip, and the strip does not move.
- Open and close an app with Acrylic selected: the strip resizes smoothly and
the closed icon fades out; the background must stay frosted throughout, with
no opaque frame.
- Hover a grouped app and right-click a single app, then close the menu: the
  unified Dock+menu opens and closes without flashing black or the solid fill,
  including on promotion from the hover picker; the strip keeps its live lens
  and stays in the same screen position across an app opening or closing and
  across a menu opening or closing, including on a still desktop where no new
  display frame arrives.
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
