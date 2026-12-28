# The overlay and the glass material

## Desktop Acrylic in GPUI

Choose **Acrylic** in Settings and save. Settings uses checked Windows
Desktop Acrylic on its standard window frame. Compact and expanded search,
All Apps, Clipboard, Power, What's New, Media, the Dock and chooser, AppBar
and its popups, and the indexing notice are borderless GPUI surfaces. They
use capture-free Windows host-backdrop Acrylic: a Gaussian-blurred host
brush with no Nex-added color wash. It samples behind the window, not a screenshot
of the window or an image of the wallpaper.

Acrylic overlays render on the lower composition slot of the **same HWND**.
Their compositor clips are physical-pixel rectangles with the same rounded
outline as GPUI. A two-part Dock has two clips so no blur or input fills its
gap. Keep the front opaque until the effect factory and first composition
commit succeed on the current HWND, geometry and DPI. Resizes invalidate
old receipts, including compact → expanded → compact. The optical Glass
worker and launcher Acrylic never use the lower slot concurrently. The
Windows tray menu and common dialogs continue to follow the OS. Settings
uses the operating system's intrinsic Desktop Acrylic tones, not an added
Nex palette.

No whole-window frame expansion on borderless surfaces. No additional HWND,
screen capture, permission prompt, AppBar requirement, or preview flag for
Acrylic. Unsupported composition, High Contrast and disabled transparency
retain a solid face. Windows 10/11 always compose: qualification uses the
actual composition HWND and a successful DWM attribute read, not the
legacy `DwmIsCompositionEnabled` Boolean. Without a compatibility manifest
that Boolean can say FALSE even when DWM is on. A log saying `clipped compositor Acrylic committed`
means the clip and effect submitted, **not** visual verification. Move a
contrast pattern behind the initial compact launcher, then repeat at expanded
height and over another app with the Dock and AppBar unfocused. No second
square layer, rectangular color bleed, or unblurred desktop text.

### Edge and exterior shadow

Acrylic has no added body tint. The launcher reuses its existing physical
one-pixel stroke with a neutral edge to stay recognisable on both white and
black; the neutral edge is important because a black shadow cannot be seen on
a black background. The Dock, its picker, AppBar menus and the indexing notice
also retain a bounded edge. Do not give the full-width AppBar strip a floating
shadow over its reserved work area. Settings keeps its native Windows frame
and shadow.

A rounded Acrylic client can have a small exterior-only alpha shadow on a
nonactivating, click-through owned Win32 window. The mask is clear over every
painted sample of GPUI and the Dock picker gap. Paint it above the source's
HWND so its darkness cannot feed the host-backdrop brush behind that HWND.
The screen work-area bounds cap uploads. Geometry changes and hide/cloak
invalidate stale shadows; no owner resize, input or focus change. Honor
Windows' window shadow and High Contrast policy. Leave the optional optical
Glass worker and the older opaque-shadow experiment unchanged.

## GPUI optical launcher preview

In Settings → Appearance, select Liquid Glass and explicitly allow Launcher
display capture. The legacy process override
`NEX_GPUI_LAUNCHER_MATERIALS=allow-monitor-capture` also grants permission
independently of the switch. Use a disposable
Windows desktop without private content. This grants the preview access to
**the whole monitor** containing the launcher while it is visible in Glass. Nex requests borderless capture through Windows. A denied or unsupported request leaves the Windows indicator in place. No frames are saved,
read back to the CPU or transmitted by this path. The worker reads only
transient binary ink decisions from the GPU, once at start and at bounded cadence on fresh frames. Remove the opt-in and
restart to disable it. A GPUI build never starts the legacy DXGI worker,
including during rollback or recovery.

GPUI 0.2.2 binds the topmost [DirectComposition tree](https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd).
The shader owns the lower tree of the **same** capture-excluded launcher
HWND. The default Liquid lens keeps the 16-DIP contour and a registered
center. All three surfaces zoom the backdrop a little (`LIQUID_ZOOM`, 1.05)
and soften it with the same subtle blur (`LIQUID_BLUR`, 2 CSS px sigma) before
the lens displacement, plus 1.06 saturation and subpixel dispersion. The
transmitted ray bends along the smooth normal of the rounded contour over a
shoulder of 48% of the short side, capped at 36 DIP. Both the bend direction
and its inward depth come from one optical rounded box whose corner radius is
the shoulder width, so a corner turns the pull continuously through a quarter
circle instead of joining two straight axis pulls at a right angle. The
optical corner radius is kept close to the true contour radius: max(r, 24 DIP)
capped by the sheet's half short side. The shoulder width is min(36 DIP, 72%
of the half short side, 1.32 optical radii): the 72% cap leaves a flat middle
on short sheets so the top and bottom bends never meet in a horizontal seam,
and the radius cap keeps the 56.7% peak lip travel inside the optical corner
radius so adjacent rays stay ordered. The lip slope of 1.5, index of 1.5 and
effective depth of 1.36 shoulder widths set peak travel to 56.7% of the
shoulder; a bounded ramp reverses the offset to −5.5% at 88% of the shoulder,
then eases back to zero with zero slope. The optical box's distance field only
creases at full shoulder depth where the shoulder is already flat, so no
straight seam appears inside a corner.

Lighting retains a separate bevel covering 44% of the short side up to
24 DIP. A rounded lip modulates Schlick reflectance. A second ray approximates
internal reflection by sampling 1.82 shoulder widths inward at the edge
and converging on the transmitted ray over the outer 17% of the shoulder. This compresses a reversed band of nearby
color into the edge. The tap stays inside the existing crop. Two opposing
glints follow the contour while the main image keeps its continuous ray
map. The flat body receives no displacement or extra reflection.

Liquid lifts midtones by 0.12 × channel × (1 − channel), independent of
the selected ink. Changing ink cannot dim the center or lift a dark window.
A bounded directional footprint derived from the local warp Jacobian
compensates for changing magnification. It does not blur the outline,
edge light, or foreground. The 0.58-DIP specular line retains its one
physical-pixel minimum and is symmetric in |depth|: pixels whose centres fall
just outside the contour while still carrying partial coverage are lit rather
than turning the sheen into an undefined (NaN) colour that would cut the lip
short around corners. At higher DPI the surrounding source pad scales
with the lens; it still
never crosses outputs. The foreground stays transparent except its ink
and controls, and never paints a second outline over the shader. Apple's [Liquid Glass
walkthrough](https://developer.apple.com/videos/play/wwdc2025/219/?time=363)
describes the adaptive balance of lensing, edge highlights and softer
scattering, and its [Control Center image](https://support.apple.com/guide/mac-help/quickly-change-settings-with-control-center-mchlc9d0e1f2/27/mac/27)
shows grouped controls on one reading plane. Apple's [material
guidelines](https://developer.apple.com/design/human-interface-guidelines/materials)
distinguish Regular and Clear but do not publish the system blur or
lens constants. The settings above therefore describe Nex, not macOS.

The old WebView painted no container tint: its lower shader applied a
3–12% scene-adaptive wash, and the page selected its own light/dark ink
using worst contrast across a 4×4 tile grid, a 300-ms dwell, a 500-ms
cooldown and a quantized 5%-step luminance ramp. The new preview leaves
out that whole-panel wash. The GPU chooses one black- or white-ink palette for the launcher as a whole.
Only that binary choice reaches the foreground; no image, image sample,
luminance, statistic, or histogram is read to the CPU, stored, logged or sent.
Liquid and `classic-unfolded` can vote on new accepted frames up
to five times per second, with a non-blocking one-byte poll. The original
`classic-corner` comparison and the `baseline` comparison retain their original
fixed vote and transfer. A distinct crop owns the vote in the combined path.
Liquid votes on an 8×8 grid with a soft luminance threshold around 0.18.
The middle 42–58% of the vote holds the existing ink. The worker rejects
stale votes and waits for stability. A still may settle from one fresh vote.
Moving scenes require two matching votes. Each committed sheet eases its
foreground colors over 140 ms while the lower tree stays visible. A single
palette cannot ensure contrast over every detail on mixed backgrounds.
The classic unfolded profile keeps its opaque handoff because its shader
changes brightness with the foreground.

The Launcher uses the shared live Glass engine (`refraction/live.rs`), the
same one the Dock uses. It is one full-window sheet sized to the physical
client rect with the Launcher's 16-DIP corner radius, padded and clamped inside
the monitor it is on. Near the silhouette the Liquid coverage is supersampled
(8x8 sub-pixel area coverage in the shader) so curved corners carry the same
smooth anti-aliasing as the WebView/Chromium clip; the GDI contour mask sits
2 px outside the outline (the WebView region slack) so partial coverage and
integer region rounding can never shave a corner pixel. Every live sheet (Dock strip and picker, Launcher, AppBar
dropdown) uses the Liquid look: the backdrop is read slightly magnified
(`LIQUID_ZOOM`, 1.05) and softened with one subtle uniform blur (`LIQUID_BLUR`,
2 CSS px sigma) from the crop's 13-tap mip pyramid before the lens
displacement, with the frost kept even to the edge (`rim_frost` 1.0). That is a
light softening far short of Windows Acrylic frost (`ACRYLIC_BLUR`, 18 CSS px):
it calms a busy backdrop without hazing the pane or leaving a sharp ring at the
rim. Compact search, results and the app library are geometry
changes on that same live surface: the worker re-clips in place from its
retained backdrop frame, the finished frame holds its screen pixels with a
temporary visual offset through the resize, and the acknowledgement stays live
(see [the Dock note](gpui-dock-glass.md)). The old 34 ms resize deadline, the
one-time capture refresh and the opaque ink cover are gone. While the first
verified frame for a placement is pending, the sheet paints nothing: the
desktop stays visible until the lens frame and its scene-voted ink arrive
together, so there is no scrim flash, no opaque block and no guessed white
foreground. With no clipped Acrylic layer to release, the worker starts in
the same draw instead of waiting a frame.

With `classic-unfolded`, each compact or expanded placement votes on its own
first accepted crop, holding the previous polarity only inside the new crop's
hysteresis; the previous geometry cannot acknowledge the new frame. A
placement that stays invalid for 600 ms fails open instead of holding a stale
image. WARP uses the exact crop and tone paths but cannot prove a flash-free
live Windows animation. The historical 30-DIP outer contact shadow depended on
a separate, padded window; it is preserved only in the test baseline, not
approximated inside the client.

This covers the Launcher and its views only, including the compact bar,
results, All Apps, Clipboard, Media, Power and What's New. Selecting Glass
with no optical consent uses clipped Windows Acrylic, not refraction and
not a wallpaper substitution. It uses the existing rounded Launcher bezel,
with a readable cover until Windows commits the current clip. When the OS
refuses transparency or enables high contrast, the cover remains solid. A
failed optical worker can also use Acrylic, but only after its queued/active
lower-tree reservation is released. The two layers never share the lower
target. Only a fresh GPUI draw that has released Acrylic may start the optical
worker, even if a geometry message arrives first.

No new window, work-area change, focus target or capture permission.
Launcher consent applies to none of the other windows; AppBar and Dock
have separate policies and Settings is unchanged. Black, White and Acrylic
keep their existing behavior. `surface=solid-until-presented` only reports
an optical request. The Launcher logs `[gpui] Launcher material=glass face=…`
(`solid`, `frost` or `lens`) and the engine logs
`Launcher live Glass presented … source=display-backdrop cursor=off`.

The worker requests [cursor-free Windows Graphics Capture](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.iscursorcaptureenabled)
and checks the setting before starting. The worker also re-checks its
own exclusion before opening capture and before processing each frame.
A presentation needs a matching monitor-sized source, a compositor
timestamp after the current placement, and a successful swap-chain
present and composition commit. On an excluded window changing size on
an otherwise static desktop, the worker can restart that same already
authorized source once if no fresh frame arrives. It never reuses a stale
one. Hiding, changing materials or losing ownership invalidates old tickets.
Unsupported composition, failed exclusion readback, High Contrast,
disabled transparency, a missing shader or a failed source keeps the
launcher opaque. Look for `[gpui] launcher material=Glass refracting lens
presented`, not a legacy renderer line.

A present proves the renderer ran, **not** that a particular driver returned
live pixels behind the excluded window. Check a moving pattern, no reflected
pointer or text, no black rectangle, switching in and out of both materials,
and compact ↔ results ↔ media at 100/125/150%. Hide immediately and verify
the WGC indicator ends. Do not treat a screenshot or a solid fallback as a
visual pass.

### Historical WebView corner/softness proof

The archive is exact `glass_ps.hlsl` from both latest shipped WebView
[v3.5.2](https://github.com/haxllo/nex/blob/b70a733103f2b59615cc775d5079d28535a95a9a/apps/core/src/overlay/glass_ps.hlsl)
and [the final pre-removal parent](https://github.com/haxllo/nex/blob/71e90c9062d28af30617e6bbd4335be7d5e2ef70/apps/core/src/overlay/glass_ps.hlsl)
of #706 (the same Git blob `bc4d9abd9cf4f5606d27101e72e9522a27272057`).
Their window Launcher calls `Look::clear`; the final WebView AppBar had
its own shorter shoulder and is not a Launcher reference.

The candidate is a Launcher-only opt-in preview. In an explicitly authorized
disposable Windows desktop with generated content, set the existing
`NEX_GPUI_LAUNCHER_MATERIALS=allow-monitor-capture` consent and additionally
`NEX_GPUI_LAUNCHER_GLASS_PROFILE=classic-corner`. The profile variable alone
does not start capture or change its bounds. The log reports
`profile=ClassicCorner` only after a valid frame. Restart with the
profile set to `baseline` to compare the #738 preset in the same binary. Remove
the capture opt-in and restart after the session.

The original Classic Corner profile intentionally retains WebView's signed
normal reversal. It leaves the signed straight-edge source map, body zoom
and body mip unchanged.
Only the wider optical rounded-box normal’s local C² tangent join
changes, inside the same measured 16-DIP outline. The original static
directional light and outline ramp stay; there is no dynamic lighting.
Band filtering uses that map’s footprint, tapering to the unchanged
2-DIP historic body filter. It matches softness within the Launcher;
it does not change blur on separate Dock, AppBar, or Settings surfaces.

Rows top to bottom: authored source, archived compiled WebView shader
with a settled 3–12% fixture wash and 44-physical-pixel shadow margin,
same archive without wash/shadow, current #738 softness candidate,
localized corner/softness candidate. The archive preserves the full
historical material pass, not a recreated CSS screenshot. Legacy ink
and text are not painted in the proofs; existing GPUI semantic ink
and no-label-background policy are unchanged. The opt-in native candidate
does not restore the adaptive decorative wash or padded outer shadow.

### Classic Unfolded optical A/B

A bright line under the old lens can appear twice: the old inward sample
offset falls faster than one screen pixel per pixel of depth across much
of the rim. Its sample position first moves backward, then forward as the
shoulder blends into the body. More blur does not fix that fold.

The combined `classic-unfolded` Launcher profile keeps Classic Corner's
rounded direction, original thin directional light, 1.03× body zoom and
2-DIP target softness. The optical change replaces the source distance with
a compact smootherstep shoulder and small outer lip that meet the unchanged
center smoothly. The same opt-in also selects the adaptive ink path described
above. Other surfaces, default optics, accessibility fallback and capture
eligibility are unchanged. The original `classic-corner` still provides its
existing optics and held ink during expansion for direct comparison. This
preview does not represent Apple's private optical renderer.

In synthetic CI, `classic-unfolded-*-*dip.png` puts the generated source,
Classic Corner, and Classic Unfolded in that order. Dark scenes occupy
rows 1–3, bright scenes rows 4–6. The report checks signed two-dimensional
source steps, a single marker line's repeated crossings, corner coverage,
and center invariance across both Launcher sizes and 100/125/150%. These
generated images do not verify actual Windows backdrop capture. The separate
`classic-unfolded-expansion-measurements.txt` follows one fixed screen-space
line from compact to expanded in 17 steps at each DPI, including the
44-DIP shoulder cap around 104.5 DIP. The 150% left-edge contact sheet
(`classic-unfolded-expansion-150pct.png`) compares source, Classic Corner,
and Classic Unfolded in columns, with heights 64/88/104/108/186/272/418 DIP
down the rows. This checks the sample field during modeled growth, not the
timing of HWND resize, capture, or reveal.

Test live
only under the existing disposable-desktop conditions above: the profile
selector is `NEX_GPUI_LAUNCHER_GLASS_PROFILE=classic-unfolded` and a valid
presentation reports `profile=ClassicUnfolded`. The separate existing
material flag remains the only capture consent.

### Synthetic A/B evidence

The Windows CI artifact `nex-glass-optics-ab-<revision>` contains generated
rows: unmodified source, historical WebView optics, the untinted optical
control, and current GPUI contrast treatment at 100%, 125%, and 150%. Also includes 150% expanded size. The
GPU test compares tilt polarity at both edges against zero depth, checks
the 16-DIP antialias ramp and transparent corners, measures center detail
vs a 5.6-DIP frost control and verifies that the center difference is only
the legacy wash. Historical adaptive ink is calculated from synthetic
tiles for reference; the image rows isolate the lens, not a screenshot
of the foreground or window manager. Additional WARP checks classify
flat dark and light scenes, then keep that ink fixed while bright, dark,
busy and split scenes pass underneath. They check center detail, rim
stability and contrast of body, secondary and faint text. The
`rim-softness.txt` test evidence compares phase-resolved sinusoidal
modulation at the rim and center, factoring out a simple side's measured
magnification. Compact and expanded are each checked at 100/125/150%;
a flat-backdrop fixture isolates the unchanged directional light and
edge mask. The historical row includes the old external shadow.

To reproduce offscreen on Windows, run
`cargo test --locked -p nex --lib --no-default-features --features gpui-panel gpui_legacy_optical_launcher_compares_historical_and_tint_free_lenses`.
Set `NEX_TEST_SYNTHETIC_GLASS_DIR` to an output folder to retain the PNGs
and numeric results. This test reads only its own generated render targets
and never opens a window, sets a capture opt-in, or samples the desktop.
It is not the disposable desktop presentation test.

## What renders what (legacy launcher)

Historical WebView architecture follows. It is not the current GPUI path.

The Settings button is an action, not a second embedded editor. In a GPUI
build it opens [native Settings](gpui-migration.md#native-settings-535)
even on the legacy launcher. Only feature-off builds have a Settings page.

Two surfaces are stacked and kept aligned:

| Surface | Drawn by | Contains |
|---|---|---|
| Page | WebView2, from HTML, CSS, and JavaScript | The search field, rows, tiles, the assistant, the Settings button, What's New |
| Glass | A Direct3D 11 and Direct2D renderer on its own thread | The backdrop capture, the pane material, the rim, the shadow |

The glass window is a separate top-level window: borderless, click-through, never
activating, hidden from the taskbar and from Alt-Tab. It sits pixel-aligned beneath
the page.

It could not be a child window under the WebView. A transparent Direct3D child
presented without error and never reached the screen, under flip presentation,
bitblt, and GDI alike. Input reached it; pixels did not. Moving the material to a
top-level window is what made it visible.

### The bar

**GPUI builds:** [the native AppBar](gpui-opaque-bar-preview.md) uses a
single Win32 reservation and a verified GPUI frame. It has no page, page
transport or backing glass pane; unsupported geometry returns the edge.
The page and material notes below describe the separate
**feature-off** build, not a fallback or a second live strip.

The bar along the top edge is the same split at a different edge, and it was only
learned once the hard way. `overlay::bar` registers with `SHAppBarMessage` so the
shell reserves the strip, and the page at `bar.html` paints what is inside it.

The phase that built the reserve painted the strip with GDI from the window
procedure - a class brush, `WM_ERASEBKGND` and `WM_PAINT` - and it never appeared:
a maximised Chrome started at y≈30, proving the reservation, while the pixels at
y=2..28 stayed the wallpaper. The paint was in the wrong layer, which is the same
mistake as painting the panel with GDI. The scaffolding is gone: no class brush,
no paint arms, no colour on the window, so the strip is transparent until the bar's
page paints it. The window owns the edge; the page owns the pixels.

The same strip also turned out never to be *shown*. The reveal was gated on
`!shown` and the tick that created the window set `shown = true` itself, so
`ShowWindow` was unreachable and a created window reserved its edge while painting
the desktop. A window that holds an edge and is never shown reads exactly like a
window that paints with the wrong layer, which is why the pixel test is the check:
a hidden window and an unpainted one both come back as wallpaper.

The bar is served by the same `nexasset://` environment as the panel - a path
filter on the page name, not a second registration - because environment creation
is not concurrency-safe across threads sharing a user-data folder. The page is
built on the bar thread, where its window is, and `overlay::lock_webview_build` is
what makes that safe: the hazard is *concurrent* creation over one folder, not
creation from another thread, so every creation in the process takes the lock and
they run one at a time.

It was built on the host thread first, because the panel's environment is built
there. On hardware that blocked the UI for 7.7 s on the first bar
(`ui_cmd_slow cmd=BarWindow ms=7753`) - the whole reveal path frozen behind a
second environment. Keeping the handle-publish-and-retry shape was not enough; the
cost had to leave the thread that pumps the hotkey. Its palette
arrives as CSS custom properties (`--bar-surface`, `--bar-foreground`,
`--bar-border`, `--bar-height`) from the same config the panel reads, and it
scores contrast over its own top strip rather than the panel's rect: a bright
title bar at the top edge is exactly what the worst-tile rule exists for.

Contents are the page's job (`bar.html`, `bar.css`, `bar.js`): the Nex menu on
the left, the search entry in the centre, and the status cluster with the clock
on the right. The left end used to hold the app pins, which is a second copy of
the launcher's Quick Launch; it is the tray's menu instead. The page talks back
to the host on two separate slots - `__NEX_BAR_CMD__` for the last action and
`__NEX_BAR_POPUP__` for the popup rectangle - because closing a menu and running
its row happen in one click, and one slot kept only the last of the two.
`bar_enabled` still defaults to false until the bar's acceptance checks pass.

## How the material is built

The renderer captures the desktop behind the panel, blurs it, and then displaces
it toward the edges so the background appears to bend into the pane.

Two things are deliberately separate here, and the split is what makes a second
surface possible:

| Piece | Owns | Count |
|---|---|---|
| `Capture` | the DXGI output duplication and the full-frame desktop mirror | one per monitor |
| `Presenter` | the composition swapchain and the DirectComposition tree for one window | one per surface |

So it is not one per window. A second surface cannot be a second `GlassLayer`: DXGI allows
exactly one duplicator per output, and a second `DuplicateOutput` on the same monitor
fails `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`. The bar is therefore a second `Presenter`
over the panel's feed, never a second capture.

The capture comes from DXGI Desktop Duplication. The composition is a chain of
Direct2D effects (a Gaussian blur, an alpha mask, a displacement map, colour
matrices, and a composite), plus an HLSL pixel shader that carries the per-pixel
part of the material: surface slope, channel separation, and the edge light.

A few consequences follow from that design:

- **The pane shows what is actually behind it, not a screenshot of the page.** The
  centre stays comparatively clear while the border bends.
- **The silhouette is per-pixel.** Rounded corners are part of the surface rather
  than a clipped rectangle, so they stay smooth at fractional display scaling and
  no straight step appears where the curve meets the edge.
- **The tint is derived from the backdrop.** The tint colour and alpha follow the
  panel's own captured pixels, so a dark window underneath makes the pane read
  deeper without a fixed tint being applied.
- **The text palette is scored, not thresholded.** Both palettes are scored by
  their *worst* tile of the captured backdrop — the composited surface with the
  ink ramp applied — and the panel only flips when the other palette beats the
  current one by `PALETTE_MARGIN` (a ratio, not a difference: the two scores climb
  steeply through the middle, so an additive margin would give a band about 0.01
  of luma wide). Dwell and cooldown then gate the flip itself. The score is
  measured against the alpha the running material actually paints, so acrylic
  (whose tint is lifted and scaled) is not scored as if it were the lens.
- **All capture and rendering run on one worker thread.** The UI thread only moves
  and shows the window, so a slow frame cannot block input.

## The page's own chrome

The lens is the material. The page sits on it and draws only the surfaces it owns —
the composer, context menus, chat panels, and the footer controls — as tiers of
tint, rim and sheen. It never uses `backdrop-filter`: the page is transparent where
those surfaces are, so a filter would sample the desktop rather than the pane and
would lose the lens a second time over.

Three tiers, from `--glass-thin` to `--glass-thick`:

| Tier | Fill | Worn by |
|---|---|---|
| Thin | 44 % of the base colour | Icon-only controls, on hover and focus |
| Regular | 52 % | The composer, the jump-to-bottom control, a pressed control |
| Thick | 64 % | Context menus and chat panels; the composer once focused |

Fill rises with the amount of text the surface has to carry. The three percentages
are the calibration dials: raise them for legibility, lower them for material.

Every tier surface shares the same edge treatment. A 1 px border carries
`--panel-edge` on the sides and `--panel-highlight` on top, so the rim is lit from
above rather than evenly, and the first `background` layer is a `--panel-glint`
gradient that fades out above the content. Both are plain declarations rather than
pseudo-elements, which keeps `::before` free for the state layers and stops the
sheen from competing with the focus ring drawn in `box-shadow`.

The composer deepens from regular to thick on focus instead of turning opaque: it
is still a surface on the material, and the extra fill is what makes the caret's
row read as active.

### When the material is not available

| Condition | Result |
|---|---|
| `prefers-reduced-transparency: reduce` | Tiers and sheen go solid; the rim stays, because it is the only edge signal left once the fill stops carrying the backdrop |
| `forced-colors: active` | Surfaces become `Canvas` with a `CanvasText` border |
| Opaque panel modes | The page paints its own background; the tiers are already on an opaque surface |

### When the capture is lost

Desktop duplication can be taken away mid-run - `ACCESS_LOST`, a fullscreen
exclusive app, the secure desktop during a UAC prompt, or another process holding
the output. `DuplicateOutput` then refuses with `E_ACCESSDENIED`, which can last
minutes.

Six consecutive failures latch `GLASS_FAILED`, the worker sends `GlassFailed`, and
the host parks the layer and gives the page an opaque surface. The retry loop backs
off (500 ms doubling to 5 s) and logs the first three attempts and every twentieth
afterwards, so one incident is a handful of lines rather than hundreds.

The latch is **timed, not counted**: `CAPTURE_FALLBACK_MS` or three attempts,
whichever comes first. Counting attempts was right while retries were a flat
500 ms, but with a backoff six attempts is 12.5 s, which would leave the panel
see-through far longer than the outage it is recovering from.

**Startup is exempt until something can be seen.** Every launch loses capture
about a second in (`keyed mutex was abandoned`, then `E_ACCESSDENIED` while the
output settles), so the timed latch fired on every start and made the first show
arrive opaque and then recover. While the panel is hidden and `n_pre == 0` - no
frame has ever been presented - there is no glass on screen to be see-through,
so the latch waits `STARTUP_CAPTURE_FALLBACK_MS` (4 s) instead, and retries stay
at `STARTUP_RETRY_MS` (250 ms) rather than backing off, because the backoff was
what stretched the blip past the moment the panel was opened. A panel that is
visible, or a loss after frames have flowed, keeps the short 1.5 s rule.

The latch clears only on **evidence**, not on a single frame: `RECOVERY_FRAMES`
frames over `RECOVERY_STABLE_MS`. A storm hands out single frames between losses,
and un-parking on one of them is what used to leave the page transparent with
nothing behind it - text and border over the desktop, no material (CIQ-323).

### When retrying cannot help

Most refusals are "someone else has the output for now", and waiting is the whole
answer. Two are not: the device was removed under the worker (a driver reset or
update), or the panel moved to a monitor driven by another adapter (a dock, an
external display on the dGPU). Both only ever express themselves as
`Capture::start` failing, and retrying against the same device cannot clear either -
the worker used to sit there until the process exited, opaque, warning every
attempt (CIQ-270).

So on a capture-start refusal the worker asks two questions before retrying:

- `ID3D11Device::GetDeviceRemovedReason` - a driver reset names itself here;
- does the adapter that owns `MonitorFromWindow(hwnd)` still match the adapter the
device was built on, compared by LUID, and recorded on the engine at build time
and logged with the swapchain line?

If either says the device is wrong, the engine is thrown away and built again on
the adapter that owns the monitor now. The rebuild is rate-limited by
`ENGINE_REBUILD_COOLDOWN_MS` (2 s): a removed device keeps reporting itself removed
until a new one exists, so without the cooldown a dead GPU would be rebuilt on
every retry, four times a second while hidden, each costing the whole geometry
pass. An unknown adapter on either side is not treated as a mismatch, because a
rebuild costs more than one more retry.

## Acrylic: the same silhouette, no lens

`panel_background = "acrylic"` draws on the same GPU layer as glass, from the
same capture, the same frost pyramid and the same `rounded_mask`. Only the look
constants differ (`glass_ps::Look::acrylic` versus `Look::clear`): the bend, the
colour split and the middle zoom are zero, the frost is much wider
(`ACRYLIC_BLUR`), and the wash is lifted, because on the lens the bend and the rim
carry the edge and here there is nothing else between the text and the wallpaper.

There is no rim light. The lens rim is directional — lit from one corner and
faded around the outline — which is what makes a lens read as a bevel; on a flat
sheet the same term leaves the border thin on one side and gone on the other. So
acrylic draws its edge the way the opaque themes do, as a uniform 1 px inset
outline on the page (`html.bg-acrylic #panel::after`), and the shader's rim terms
stay at zero.

The mode is held in `refraction::PanelMaterial` and sent through the existing
`GlassConfig` channel, so switching material never rebuilds the effect graph and
never touches a lens constant. That is what keeps the corners identical: they are
part of the shared mask, not a per-material clip. `PanelBackground::is_opaque()`
returns false for acrylic — reporting it opaque parks the layer and leaves the
panel solid.

Acrylic needs the same conditions as glass (desktop duplication available,
transparency not reduced). When those fail, `effective_panel_mode` falls back to
the opaque panel for the current theme, exactly as it does for glass.

One known gap: the D2D effect-graph fallback (used only when the HLSL shader
fails to compile) still draws the lens, so acrylic would look like glass there.
That path is a startup-failure path, not a mode.

## Why the first show can be slightly slower

The glass reveals only after a presented frame that matches the panel's real size.
Opaque modes reveal as soon as the page paints. That is deliberate: revealing a
frame prepared for the collapsed search bar and then growing into rows would show
backdrop captured at the wrong size.

The result is that the first show at a height or size not used since Nex started
can take a fraction of a second longer. After that the frame is ready and the show
is immediate.

## Fallbacks

The material degrades rather than failing.

| Condition | Result |
|---|---|
| Windows transparency off | Opaque surface, drawn by the page |
| Glass renderer cannot start | Opaque surface |
| Renderer fails mid-session | Opaque surface, applied at the time of failure rather than leaving a blank panel |
| `NEX_REFRACT_LAB=0` in the environment | Forces the fallback, which is how to tell a glass problem from a page problem |

An Acrylic backdrop is applied to the native window as the cheap path while the
glass renderer warms up, and it remains available if the renderer never starts.

## Screenshot and input caveats

Two of these will waste an afternoon if you do not know them.

**The panel cannot be captured.** Both windows call `SetWindowDisplayAffinity` with
`WDA_EXCLUDEFROMCAPTURE`, so screen capture returns whatever is behind the window
where the glass and the page should be. Snipping Tool, OBS, desktop duplication,
and a browser-driven screenshot harness all return the desktop underneath. A
phone photograph of the screen is the only way to capture the material, because
hardware bypasses the affinity flag.

**The hotkey cannot be driven by synthetic input.** Both keyboard hooks drop
events flagged `LLKHF_INJECTED`, so `SendInput` and `keybd_event` can never open
the panel. A synthetic Win press opens the Start menu and nothing else.

Verifying glass work therefore means a GPU readback probe of the real effect graph
at panel size, or reproducing the maths in a separate harness. Verifying page
layout means rendering the HTML outside the app and measuring
`getBoundingClientRect` values, which is the approach the testing notes describe.

## Positioning and display scaling

The panel centres on the monitor that holds the cursor, in the upper third of the
screen. The process is per-monitor DPI aware (v2), so the panel is sized in
physical pixels for the monitor it lands on and does not overflow its own frame at
fractional scaling.

A borderless window carries an invisible resize frame. The page is inset to
compensate, which is why dividers and the scrollbar reach the visible edge rather
than being clipped by roughly eight pixels.

## Page to host communication

Rust pushes state and the page renders it, with no synchronous round trip on the
hot path.

- State leaves Rust as JSON through `PostWebMessageAsJson`.
- User intent returns as short messages: query changes, submits, context menu
  actions, settings writes.
- HTML, CSS, and JavaScript are embedded with `include_str!` and served over a
  `nexasset://` custom protocol, so there is no asset directory to lose or to
  drift from the binary.

Rebuilding is required for any asset change to take effect. Editing the files
alone changes nothing at runtime.

## Icons

Icons are decoded to PNG and sent to the page as base64 data URIs inside the state
snapshot. The reason is specific: WebView2 custom protocols do not serve
sub-resource loads, so an `nexasset://` URL in an `<img>` tag is silently ignored.
Inlining the bytes is the way an icon reaches the page at all.

Extraction uses a 256-pixel native icon request normalised to a square, which is why
icons stay crisp in tiles and rows alike. When shrinking or enlarging a
transparent icon, normalization filters color multiplied by alpha, then writes
straight-alpha PNG pixels. Alpha-blended Windows icon bitmaps are converted
back from premultiplied color before normalization. Invisible RGB in a source cannot tint its soft
edges on light or dark backgrounds. Opaque sources keep the original fast
Lanczos path; native sizes that do not need resampling are not filtered.

Two caches back it: an LRU in memory and a bounded disk cache under
`%APPDATA%\Nex\icon-cache`, validated by source size and modification time. The
disk cache is versioned. Version 5 (CIQ-385) rebuilds icon entries on
demand, not by scanning or reindexing installed apps. The first miss per icon
may pay extraction and filtering once; subsequent loads reuse memory or disk.
No manual clear is needed. Older cache directories are removed on first write.
Hiding the panel trims the memory tier only; the disk tier survives, which is why
the second show is cheap.

Shortcut files are resolved to their targets so the icon comes from the real
executable rather than from a low-resolution embedded copy.

## Running-window dock (CIQ-365)

The runtime publishes a typed list of applications and windows. A foreground
change does not reorder app icons; window rows within an app still follow
z-order. Unchanged scans do not encode or send the icon payload. WebView2 is
an adapter to this model, not the source of window identity.

Click, middle-click and the per-window menu send the rendered window identity
(HWND, process/thread IDs and a host observation generation) back to the input-owning host. The dock must
still be the visible surface, the latest snapshot must contain that target, and
a fresh task-window lookup must still match its owner and executable. A stale
row is a no-op if its target vanished from the host snapshot. Windows has no
general creation ID for a top-level window: identical handle/owner reuse wholly
between scans is not detectable. Nothing here changes
taskbar settings, and this model is not itself a native dock renderer.

The dock also has a separate presentation generation. Each Win/Escape round
trip invalidates the old dock measurement, timeout, and click; the newly
prepared dock is revealed only after the current page reports its layout.
A slow WebView can measure on request without revealing unconfirmed
launcher pixels. Closing the GPUI launcher stops its own focus commands even
if a second GPUI window still exists.

## Shared live Glass engine

The Dock, the Launcher and AppBar dropdowns all run on `refraction/live.rs`.
One surface is one non-activating HWND whose lower DirectComposition tree
carries one or two sheets (a Dock strip or its combined strip+menu union
sheet; the Launcher; a dropdown) over a display or external-window backdrop.
Each sheet has its own geometry and DIP corner radius (16 for the Launcher, the
Dock strip and its union menu; 16 for a dropdown, matching the Launcher), its
own adaptive ink, and the same Liquid lens
zoom (`LIQUID_ZOOM`, 1.05) and subtle uniform blur (`LIQUID_BLUR`, 2 CSS px
sigma, even to the edge), so every glass window matches; each surface supplies its own consent, ownership,
capture-exclusion and refusal policy plus its log names. Geometry changes on
the same window, epoch and backdrop re-clip in place, and the lens shoulder
width and optical corner radius glide from the previous sheet's values to the
new ones over about 160 ms (composed from the retained backdrop frame at the
16 ms pulse) so a Launcher or Dock resize morphs its curvature instead of
snapping; a retarget mid-glide redirects the destination without restarting
the clock. The Launcher also tweens its bottom edge/client height over that
same 160 ms ease-out (top anchor fixed, intermediate plans published per
frame, content crossfading 135 ms), and the Dock animates its strip width,
slot slide and leaving-icon fade on every face including live Glass, where the
sheet is re-clipped in place from the retained backdrop on each sampled width.
The Dock picker settles its content over 160 ms, AppBar dropdowns open over
140 ms, and page/view switches slide-and-fade by a few pixels. Dropdowns close
immediately: Solid, clipped Acrylic and live Glass each own a lower layer, so
a close fade that left that layer up would show a blank panel/lens and an
optical teardown racing it could commit an Acrylic fallback flash. Clicking
the AppBar strip background also dismisses an open dropdown; button clicks
stop propagation so they keep their own toggle/switch behaviour. All of this honours Windows "Show animations in Windows"; a new
window, display, epoch or policy retires the show.

The Dock's combined sheet passes its strip/menu silhouette through
`uUnion` / `uUnionB`: the shader evaluates one union SDF (menu box, strip box
and concave quarter-circle fillets) for coverage, depth, rim normal and
shadow, so the open menu and Dock share a single outer rim instead of two
touching rounded rectangles. Independent sheets remain strictly disjoint.

`uUnion.w = 2` selects the offset form used by the Dock quick-settings
pill: the same one sheet carries the strip box plus one morphing box
(`uPanel`: centre offset and half extents in the shader's sheet-centre
space) that interpolates from the pill rect (closed) to the panel rect
above the strip (open) with the picker tween, so the pill surface itself
expands instead of a second sheet appearing above a static pill.
`union_sdf_offset` in `dock_shape.rs` is the CPU mirror, and the Acrylic
clip and exterior shadow read the same offset SDF; `uPill` is carried at
zero in this form. Panel and strip heights come from one sizing function
shared by rendering, placement and the input region, and the client never
resizes when the panel opens — the reserved box just changes shape.

The two ink passes sample separate regions in offset form: the strip ink
votes over the strip box and the menu ink votes over the current
`uPanel` box (the pill while closed, the panel while open), so the pill
and its panel keep their own adaptive foreground instead of reusing the
strip's tone.

Directional Launcher reveals and reverse dismissals also fade the whole
surface: `Look.fade` multiplies the final premultiplied shader output
(`uFade`) while GPUI content opacity follows the same smoothstep clock. Mid-show
geometry retargets reuse the compiled lens shader, ink classifier and palette
watch and round the lens target texture up to a power-of-two capacity, so a
morph does not compile a shader, block on a GPU ink readback, or recreate D3D
targets every frame; the compositor copies only the current sheet sub-rect.

For Dock All Apps and AppBar Search, the blur pyramid covers the Launcher
client with padding bounded by both ends of the travel path. The exclusion
check covers the entire sampled area. The visible sheet moves within that
texture. `Look.sample_offset` supplies its physical origin in `uReg.xy` to
the lens and palette passes. Other surfaces keep a zero offset. The same
animation sample drives lens curvature, opacity and native clipping. A
matching presentation wakes the GPUI owner asynchronously. Stale revisions
cannot consume the new frame's wake.

## Native GPUI Dock optical preview

The native Dock and its grouped-window picker use the Liquid
profile without changing the Launcher or the taskbar lease. Each face has its
own optical geometry and adaptive foreground ink, but when the menu opens
they are one union-shaped sheet and receipt in the same transparent lower
tree. The fixed-width menu centers above the strip with no gap and concave
fillets, while the strip's placement and icon layout are unchanged; there is
no extra capture or input window.

Dock no longer relies on a foreground-window environment flag. **Allow display
capture for Dock Glass**, off by default, permits local sampling of the Dock's
display only while Glass is selected and the Dock is visible. Windows controls
the capture border. Nex excludes cursor pixels, checks its own capture
exclusion, and falls back to clipped Acrylic (or solid) when required. A
geometry change on the live surface re-clips in the same worker and reuses the
`Presenter`: its visual keeps the identity transform at rest and holds a
temporary offset equal to the window's move only while the replacement frame
is composed, so the finished frame stays on the same screen pixels through a
resize. See [the Dock verification checklist](gpui-dock-glass.md).

## Native AppBar: wallpaper strip, optional optical popovers

The native Glass strip is an alpha-tinted menu bar, not a magnifier. Its controls
are drawn once in the ordinary GPUI tree. It doesn't capture the monitor, read
wallpaper files or change Shell AppBar reservation. The scrim and status inks
maintain contrast with bright and dark wallpaper; composition off, reduced
transparency or high contrast use the existing solid face.

With Glass selected, the normal dropdown fallback is Windows' clipped Desktop
Acrylic (solid if the compositor cannot provide it). To explicitly opt into
**local capture of the entire previously focused application window** while a
dropdown is open, enable AppBar window capture in Appearance. For a
process override on a disposable test desktop, set

```powershell
$env:NEX_GPUI_APPBAR_POPOVER_GLASS = 'allow-foreground-window-capture'
```

Then start Nex. With AppBar display capture off, this grants only one
external window. Launcher and Dock permissions never apply here. Windows must confirm
cursor and secondary-window capture are both off. The same Windows permission controls the border. Windows can refuse this or omit unsupported API properties. No
frames, paths or window names are logged or written to disk. There's no image
readback, synthetic wallpaper substitute or screen-sharing change.

A live dropdown is one full-window sheet on the shared live Glass engine at
the Launcher's 16-DIP corner radius, with an independent adaptive palette
based on the captured region and the Launcher's monochrome theme tokens,
typography and rhythm. The lens plan is published when the optics qualify; the
worker starts in the same draw once any clipped Acrylic target has been
released. Until the first verified frame commits, the sheet paints nothing
(transparent) and hides its content instead of flashing the solid fallback or
a stale frame, so the glass and ink arrive together. Without optical consent
the popup uses clipped Acrylic from its first frame rather than a solid
fallback followed by Acrylic. One persistent worker per capture scope stays
warm between popups (the GPU device and shaders are reused; capture still
stops when the popup closes), so a dropdown's glass lands at Launcher speed.
DWM's own popup rounding and border are disabled so only the 16-DIP GPUI /
Acrylic / lens contour defines the edge.

The window-only path conservatively refuses shell/Explorer, Nex, layered or ambiguous
windows. A partially covered background, unknown bounds, loss of foreground or
policy, or changed source geometry retires optics. A maximized app's exact
visible work-area bounds can still qualify: the shader's padding contracts to
fit rather than reaching upward into the reserved strip. On wallpaper/unsupported
sources the dropdown uses clipped capture-free Acrylic; with transparency off
it uses solid. These are **not refraction**.

For wallpaper and mixed backgrounds, **Allow display capture for AppBar Glass**
authorizes the entire dropdown monitor and takes priority over window capture.
It defaults off, including when upgrading from window-only permission.
Nex verifies the popup's capture exclusion, placement, monitor and overlapping
Nex windows. The lens crop is padded like the Dock's, but the padding is
clamped inside the monitor's work area, so the reserved AppBar strip never
enters the crop and cannot veto the lens; a band that reaches into the strip
is refused rather than sampled or vetoed. A failed source never escalates to
another scope. Closing the menu releases capture. Disable both switches and
remove any process override to revoke all dropdown access.
The popup allows up to 120 ms for activation and uncloaking before deciding
whether to use the fallback. Hover and press feedback stay in the GPUI tree.

## Historical WebView Glass on the bar: one capture, two presenters

Phase 4 is the strip wearing the panel's material. This is the handoff for it, because the shape is forced and a later session that does not know why will do it the wrong way.

**The constraint.** DXGI allows exactly one `DuplicateOutput` per output. A second one on the same monitor fails `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`, and an abandoned
duplicator leaves the output refusing until it settles (see the note near
`refraction.rs:542`). The bar and the panel are live at the same time, so the bar
**cannot** be a second `GlassLayer` and it cannot own a second capture. Duplication of
effort here is not a style question - it does not work.

So: one capture feeds two presentations. The split is:

| Piece | Owns | Count | State |
|---|---|---|---|
| `Capture` | DXGI duplication + the full-frame desktop mirror | one per monitor | exists, unchanged |
| `Gpu` | `ID3D11Device`, `ID3D11DeviceContext`, adapter LUID | one per process | extracted: `Gpu::acquire`, held at worker scope |
| `Engine` | D2D context, effect graph, geometry, one `Presenter` | one per surface | built over `&Gpu`; panel and bar each own one |
| `Presenter` | swapchain + DirectComposition tree for one HWND | one per surface | extracted (#487) |

What shipped, in order:

1. **`Gpu` extracted from `Engine::build`** (`Gpu::acquire`). Both engines are built over one device, so the captured mirror texture is readable by the bar without shared-handle plumbing. `worker_main` acquires a fresh `Gpu` per rebuild, so a device reset still recovers.
2. **The bar's glass window + second `Engine`** in `worker_main`. Same worker thread, same capture, second `Presenter` bound to the bar's glass HWND. The bar thread publishes its HWND through `refraction::set_bar_window`; the worker reads it per pass and logs `[nex][refract] bar window published hwnd=...`.
3. **The strip, not the pane.** The engine picks its crop from the glass window's on-screen position, so the bar's glass window sits at the top strip and the top of the desktop is the source. There is no parallel "bar rect" path through the renderer.
4. **Strip geometry.** The strip has its own `bar_lens_range`: a 30 px band at the screen edge has no bottom corners to round, and the panel-shaped `lens_range` would read as a squashed panel. The corner radius is per-engine (`Engine::corner_radius`): the panel keeps `CORNER_RADIUS`, the bar passes `0.0`, so the strip is **square** — the rounded silhouette was reading as a second artefact at the strip's own edge. Rounded can come back per-surface later; `bar_corner_radius` is kept for it.
5. **The rim band is sized per surface, and a strip cannot carry a panel's.** `bezel` is a fraction of the shape's short side, which is right for the panel: 0.421 of 417 px is a ~12 px band at the outer edge where no text lives. The same fraction of a 30 px strip is a 21-of-30 px bend zone, so the strip's own contents sit inside the rim and come out smeared - not a capture artefact, not duplication, just text in the bend. `Look::bar` (bezel 0.15, about 4.5 px) is the strip's lens, selected by `corner_radius == 0.0`, which is already this surface's signal that it is a strip. The launcher needed no equivalent because its content is never near its band.
6. **The strip's window is clipped to the strip.** The glass window is grown by `SHADOW_MARGIN` on every side for the contact shadow, but on a full-width bar that band lies over the app's own title bar: the shader paints the shadow slab over it and the band hit-tests in front of it, so the app's controls below the bar cannot be clicked. `clip_bar_glass_region` trims the bar's glass window (via `SetWindowRgn`) to `SHADOW_MARGIN + strip_h` — exactly the strip's bottom edge — so the band is neither painted over nor hit-tested in front of the app, and a click there falls through. The worker also pumps its message queue (`pump_thread_messages`) at the top of each pass and while it blocks for the next frame: without that the strip's `WM_SETCURSOR`/`WM_NCHITTEST` go unanswered, which is the busy cursor and the "not responding" dialog. The panel's own margin still needs the same treatment — that is CIQ-327.
7. **The pane paints every look, including opaque.** The strip used to paint its opaque modes from the page and park the glass pane under them. That cannot work: WebView2 hides its `WRY_WEBVIEW` child HWND on its own schedule, so the page applied `native=false` while the child sat hidden and the strip was a transparent hole showing the app behind it. `ShowWindow(SW_SHOWNA)` on that child does not survive the browser re-hiding it. So opaque is a material, not a page: `PanelMaterial::Opaque` with `glass_ps::Look::solid(fill)` — every optic term zero (depth 0 kills the bend and its rim), frost 0, tint at alpha 1, no contact shadow — so the fragment is a flat fill with the panel's own silhouette on the same present path as the glass. The pane therefore presents in all three modes and is never parked, and the page is only the fallback for a lost device (`native == false`).
8. **One look per change, applied before the frame.** `set_bar_look(material, fill)` hands the strip's whole appearance over as one decision, read by the worker at the top of each pass; splitting it into material-then-colour let a theme change paint the previous surface for a frame or two — the visible hop between themes. `bar_panel_material` is the single mapping from `panel_background` to material, used by the bar thread and by the page's `data-bar-material`, so the two cannot disagree about what "black" means.
8. **The pane's show/park is one decision, taken from the config.** The worker shows the strip's pane when `bar_should_show` says the bar should show, and parks it otherwise - one `if/else`, not two conditions that look like one of them is dead. Park is cloak-only on purpose: the window keeps its last presented frame, so a re-show is a cloak lift rather than a rebuild, and a lost device leaves the last good pixels rather than a hole. The page is **not** the fallback for a parked pane - WebView2 hides its `WRY_WEBVIEW` child HWND on its own schedule - which is exactly why the opaque modes became a material (item 6). `bar.css` keeps `--bar-surface` and `html[data-bar-native="true"] #bar { background: transparent }` for the frame before the pane lands and for the no-pane state, and the worker publishes `BAR_GLASS_LIVE` only after a strip present succeeds; the bar thread polls it and pushes `native` with every state change.

10. **The page is the chrome layer, above the pane.** Two windows, two layers: the pane is the surface and the page is what sits on it. Both are topmost, so ordering among them is by insertion and the worker inserts the pane when it builds it - `raise_page` puts the page back on top after every show and every native flip. The page is never hidden: hiding it and showing it again is what made an opaque bar a transparent hole, because WebView2 restores its `WRY_WEBVIEW` child on its own schedule. Contents are one `1fr auto 1fr` row - pins, the search entry in the true centre, the clock - and the clock is the first live one (`Intl.DateTimeFormat`, re-armed at the next whole second, stopped while the document is hidden).
11. **Sound has its own panel: output, master, and every app.** Three questions - where the sound comes out, how loud, and who is making it - and one place for all three. Per-application levels come from `IAudioSessionManager2` (`audio_mixer.rs`), keyed by session instance identifier: two instances of one app are two rows, and the identifier is what a slider sends back. Devices are listed with the active one marked **and switching is deliberately not implemented**: Windows has no public API for it, only the undocumented `IPolicyConfig`, which has changed shape between releases and would break silently; the panel marks the active device and hands switching to Sound settings rather than shipping a control that works until it does not. Empty sections are hidden, so the panel carries no heading without content.
12. **Every COM read happens on the machine worker, never on the bar's thread.** `audio_mixer::sessions()` initialized an MTA on the bar thread and WebView2 answered `HRESULT(0x80010106)` "Cannot change thread mode after it is set" - the whole strip went dark, for the second time and by the same route as the volume reader before it. The worker (`nex-audio-status`) now owns the apartment and publishes audio, mixer and devices into caches that `status::read()` only loads from; commands (set volume, mute, set app level) are posted to it. The rule to keep: **`status::read()` may touch atomics and mutexes, never COM.**
13. **Each status owns its panel, and their sizes come from one token set.** Network, Bluetooth, Sound and Display & Focus are separate popups, opened by the icon that answers for them - one mega Control Center made every click open a panel about four different things. The tray menu stays on the left as the Nex menu. `bar.css` derives every control height, padding, row inset, type size and hover fill from the `--bar-*` variables plus the shared `--r-*`, `--dur*`, `--ease-out`, `--ring` and `--shadow-pop` in `style.css`; before that the same surface held 22px, `7px 8px`, `6px 10px` and `10px` paddings side by side, which is how a panel ends up looking assembled rather than designed. A radio the machine lacks is disabled and dimmed, not removed: "no Bluetooth" is information, and a button that cannot do anything must not accept a click.
14. **Brightness is probed, not reported.** `GetMonitorBrightness` can answer and still refuse to change - external monitors over DisplayPort/HDMI usually do. The first version reported those as **0%**, a level that looked real and could not be moved. `brightness()` now asks the display to hold the level it already has and treats a refusal as "unavailable", so the row is hidden instead of lying.
15. **The strip yields to a fullscreen app.** It used to stay over everything; the first version that hid did so on `SHQueryUserNotificationState`, which reports busy and quiet states for reasons unrelated to the screen, so it vanished with nothing taking the screen. The decision is now the foreground window's rect (`window_list::foreground_is_fullscreen`): it covers its monitor, has no caption frame, and is not ours. A maximised window stops at the work area, so it does not count. Hiding hands the AppBar edge back. A verified Dock replacement keeps its Explorer lease through fullscreen via the independent Restore shortcut. Hover-to-reveal, the other half of macOS behaviour, is CIQ-350.
16. **The clock never stops.** It used to stop on `visibilitychange -> hidden`, which is right for a page nobody can see - except a strip is a window the browser may consider occluded while it is plainly on screen, and the transition back is not guaranteed to arrive. The clock then froze at the minute the strip went quiet and stayed there, which reads as "the bar went to sleep". One `setTimeout` a second costs nothing beside the frame the strip already renders.
17. **The tray is the fallback surface, not a second menu.** The tray popup and the strip's menu are the same `menu_entries`, so showing both shows one list twice. The rule: the tray icon exists whenever the strip is not actually carrying the menu - the bar switched off, failed to start, or hung. A bar hidden for a fullscreen app is still carrying it and comes straight back, so that case keeps the tray retired. `TrayClient` owns both decisions (create at launch, bring back or drop later), and visibility follows a **bar-enabled-and-bar-available comparison on the tick** rather than each write site. The bar answers `bar::is_available()` from its own loop with a heartbeat, so a hung strip goes stale after five seconds. GPUI and Dock keep a fallback tray entry. Only the [recovery-capable Dock](gpui-migration.md#appbar-and-dock-migration-ciq-365), never the bar heartbeat, authorises taskbar replacement. A user who turns the bar off must still reach settings and quit.
18. **The update indicator disappears when there is nothing to install.** It carries the version, not a dot: "an update is available" without a number is a nag the reader cannot weigh. The version comes from `OverlayEvent::UpdateAvailable` and is held on the runtime worker (`bar_update`) rather than read back out of the overlay's snapshot - the strip is pushed from that worker, and reading the same fact twice is a second answer waiting to disagree. Clicking it sends `menu|updates`, the tray's own "Check for Updates" row, so the strip cannot start an update path the tray would not.
19. **The adapter and device lists come from the machine, not a guess.** `GetAdaptersAddresses` reports operational state and link type together - which is the whole difference between "has a Wi-Fi adapter" and "is on Wi-Fi" - and the strip lists only adapters whose `OperStatus` is `IfOperStatusUp`, so a disabled adapter cannot read as a connection. Bluetooth devices come from `BluetoothFindFirstDevice` with `fIssueInquiry: 0`: the list Windows already holds, not a discovery pass that would spin the radio for seconds every ten seconds. Both are plain Win32 calls, no COM - only volume needs an apartment. Two `windows-sys` feature wrinkles, both silent until a build: `IP_ADAPTER_ADDRESSES_LH` exists only with **both** `Win32_NetworkManagement_Ndis` and `Win32_Networking_WinSock`, and `IfOperStatusUp` lives in `Ndis`, not in `IpHelper` where the rest of the call does.
20. **Volume is read on a thread of its own, never on the bar's.** The bar's thread is WebView2's STA. Calling `CoInitializeEx(COINIT_MULTITHREADED)` from `status::read()` - which runs before the WebView is created - made WebView2 refuse its environment with `HRESULT(0x80010106)` "Cannot change thread mode after it is set", and the whole strip went dark, not just the volume. `status::audio_thread` owns COM instead: one worker reads `media::volume_state()` each second into two atomics, slider moves are posted to the same worker, and the bar only ever loads an atomic. Slider input is coalesced to one Core Audio call per 80 ms pause - a call per pixel of drag would be a syscall storm for a level nobody can hear at that resolution.
21. **One popup at a time.** The system menu and the per-status panels (network, Bluetooth, sound) share `.bar-menu`, the region announce, and the close rule: opening one closes the others, and a click outside or Escape closes the open one. Two open popups would be two rectangles to union into the window region and two dismissals to get back to the desktop.
22. **The strip's window is taller than the strip; its region is not.** A popup that hangs below a 30 px window is clipped by that window, so the window is `strip + BAR_MENU_AREA_DIP` and `SetWindowRgn` decides what is clickable: the strip alone while the menu is closed, the strip *union* the popup's own rectangle while it is open. The shell still reserves only the strip - `SHAppBarMessage` gets `bar_rect` with the strip's height, not the window's - so the taller window costs no reserved screen, and an app's title bar underneath cannot lose a click to invisible window space. **Only the page knows how tall the popup came out**, so the page measures `getBoundingClientRect()` and sends `menuopen|x,y,w,h` (DIPs, signed: a monitor left of the primary has negative coordinates) or `menuclosed`; the host scales by `GetDpiForWindow` and trims. The command is read while the pointer is on the strip **or while a popup is open**, because choosing a row happens below the strip.
23. **The system menu is a table, not a menu.** `tray::menu_entries(game_mode)` is the list: id, label, Win32 code, separator, tick state, the event a row sends, and whether the strip carries it. The tray's `TrackPopupMenu` appends those rows and looks the chosen code back up in the same table; the strip receives the rows as JSON and sends `menu|<id>` back, which the host resolves through `menu_event`. A Win32 menu cannot be rendered in a DOM, so the *row* is the unit the two presenters share rather than the menu itself - and a row added to the table cannot appear in one surface and do nothing in the other. Ids are state-independent (only game mode's label and tick move), so a click is never answered from a stale snapshot. "Open Nex" is `on_bar: false`: the strip is already there, and its search entry is that path.
24. **Status is read, not remembered.** `crate::status` reads the machine when the strip is about to be pushed - battery, internet route, Bluetooth radio - and there is no cached copy between reads, so an unplugged cable shows on the next push rather than whenever something expired. The strip re-reads on its own 10 s clock (`STATUS_POLL`), because status changes when the cable moves, not when a message arrives; pushing it on every hover frame would be an encode per frame for a number that moves hourly. **No battery is not 0%:** a desktop reports `battery: null` and the page draws nothing, since a strip showing 0% on a machine that cannot have one is a strip that lies. A radio that is off is drawn dimmed, never hidden - "no Bluetooth" and "Bluetooth off" are different answers to the same glance.
25. **The strip's pins are the panel's Quick Launch pins.** Not a second list: `bar_pins` reads the runtime's own loaded `quick_launch_items` (the pinned entries, in the user's order) and the spawn seeds the same rows straight from the index through `pinned_bar_items`, because the strip's first frame is a painted frame and a pins region that fills in seconds later is a bar that appeared empty. Both paths go through `quick_launch_item`, so a bookmark's title and favicon resolve the same way in the strip as in the overlay - one rule, read twice, rather than two mappings that agree until the first edit. A pin's identity is its `quick_launch.pinned` string, and its action is `launch|<path>` -> `OverlayEvent::LaunchQuickLaunch`, the event the overlay's own Quick Launch row sends. Icons come from the overlay's `IconCache`, so a pin and a search result for the same app are one decode and one disk entry.
26. **Assets are served `Cache-Control: no-store`.** They are compiled into the binary, so a cached copy can only ever be older than the running build - and it silently hides every change to the page behind a page that looks current. A `bar.js` edit that "did nothing" was this.
27. **Bar actions are a request, not a command.** The strip's page sends `{ "t": "barAction", "action": "settings" | "search" }` and the host maps it to the same `OverlayEvent` the tray and the hotkey send - `OpenSettings`, `Hotkey(0)` - so the bar cannot invent a second meaning for either, and retiring the tray icon does not take the path to settings with it. `ipc::parse_bar_action` is the one boundary: a bounded body, an exact `t`, and an unknown action comes back as `BarAction::Unknown` and is logged rather than dropped or guessed at. Everything else on that channel is still the page reporting what it applied.
12. **The strip's ink follows the backdrop, not the theme.** `barState` carries `glassLight` / `glassInk` from the strip's own palette score, and the page flips `data-theme` from `glassLight` while dropping `--bar-foreground` so `--text` wins. Painting the ink from the config token left light grey text on a pale wallpaper - the CIQ-322 failure at 1.4:1. Measured after the change: dark text at luma 59 over a 169-206 backdrop, about 7:1, with no per-frame movement in the text region.

Invariants a later change must not break:

- **The bar's page** *is* `WDA_EXCLUDEFROMCAPTURE`, and it has to be: the page
  draws the strip's contents, and the pane's duplicator captures the whole desktop,
  so an unexcluded page puts its own text into the pane's source and the rim bends
  it - a crisp clock with a smeared copy shifted a few px inward, exactly at the
  edge. Excluding the page is the only way to keep our pixels out of the one
  capture DXGI allows. The consequence is that a screenshot no longer sees the
  strip's text; verification runs read it with `NEX_BAR_CAPTURE_VISIBLE=1`, which
  skips the exclusion and logs
  `page left visible to capture ... (verification only)`. Production never sets it.
  The default path logs `page excluded from capture`; if that line is missing or
  says `NOT`, bent rim text is the failure to expect.
- **Never** build a second `DuplicateOutput`. One feed, N presenters.
- **Never** build a WebView2 environment without `overlay::lock_webview_build`. Two
  concurrent creations over one user-data folder fail `ERROR_INVALID_STATE`.
- **Never** build the bar's page on the host thread: it blocked the UI for 7.7 s
  (`ui_cmd_slow cmd=BarWindow ms=7753`).

**How to verify it, because a screenshot cannot show glass.** The panel is
excluded from capture; the bar is not. So sample the strip's pixels and make the
desktop behind it change:

```powershell
# top strip, in device pixels; x across the monitor, y inside the bar
powershell -NoProfile -ExecutionPolicy Bypass -File /g/sample.ps1
```

- A flat `#202020` (dark) or `#f3f3f3` (light) means the page is painting its token and there is no lens, or the lens is not presenting.
- Refracted desktop means the strip's pixels move when a window behind the bar moves. That is the pass condition, and it is measured, not eyeballed.
- Ask the user for a phone photo only to judge whether it *looks* right; a photo is the only capture of the material itself.

State now: steps 1-5 ship on this branch; the reserve, the strip pane and the
palette all exist. The strip is still flat `#202020` in a last-measured session,
which is correct only if the pane is not presenting - so the pass condition is a
pixel sample of the strip with a window moving behind it, not a screenshot. The
`native` flag is what tells the page to drop its surface; a page that stays opaque
over a presenting pane is exactly the "flat `#202020`" symptom above.

## The warm release

The WebView is never torn down between shows. A timer thread arms on hide and
trims the icon cache after the configured delay, keeping the web view resident.
That is the difference between an instant show and a cold start, and it is the
reason `ui_warm_release_ms` exists as a knob.

## Next

- [architecture.md](architecture.md) for where the overlay sits in the process model
- [testing.md](testing.md) for how to verify layout and glass work
- [../adr/](../adr/) for the stack and renderer decisions

### Adaptive Dock geometry

The Dock centers a 48-DIP app strip and a 140-DIP status pill together,
with a 6-DIP gap and 24-DIP end radii. The host reserves expansion space
before opening a panel. Each frame samples the available physical pixels
once for GPUI, the native click region and the material. The native region
update runs on the window thread after paint to avoid re-entering GPUI.

Glass crops the two islands to their occupied span. The shader takes the
strip's horizontal offset and the pill's bounds for both the outline and
the independent foreground samples. Acrylic clips two rounded rectangles
directly. Only the connected app chooser needs a concave join and row bands.
The WARP test `gpui_dock_islands_warp_tracks_fractional_dpi_and_clear_gap`
compares synthetic coverage to the CPU contour at 100%, 125% and 150%.

### Shared Liquid lens verification
The historical 56-DIP Dock fixture has a 26.88-DIP optical shoulder with approximately
15.2 DIP of inward travel at the contour and a 1.48-DIP outward bend
before the unmagnified center. A thin, backdrop-colored reflected rim uses one tap inside the
already validated source crop; this does not extend capture or alter the
16-DIP outline. Launcher, picker and AppBar share this profile.
The synthetic Dock tests check the signed GPU ray map for a visible minimum
displacement and no folding at three scales, plus a moving color boundary
and diagonal line rendered with the old and new presets. At the orange
and blue boundary in frame 2, the readback checks opposite color polarity
on the first pixel and 3 DIP inward along both horizontal edges.
