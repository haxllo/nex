# Launcher-scale Glass Studio

This is an optical design comparison, not a new theme, preview executable, or
release. The production **#738** material does not change. The Windows test
creates only WARP textures, does not open or sample a window or monitor, and
never changes permissions, app settings, scope, geometry, or capture behavior.
A live exterior shadow is **not** enabled.

## Three directions

| Study | What makes it feel different |
| --- | --- |
| **Rolled** | A broad rolled shoulder carries the material without a conspicuous white rim. The body stays at 1.00× with no color grading, and the Snell bend tapers smoothly into identity. |
| **Lightfield** | A shorter, polished shoulder gives the local bright reflection room to take the lead; the soft key moves across the edge as the synthetic lamp passes. It is an independent lighting-led direction, not a preset with more frost. |
| **Depth** | A longer, slightly deeper shoulder and quieter reflected light support a larger pane. There is also a neutral exterior contact falloff **in the synthetic padded fixture only**, showing how the glass could sit above the desktop without painting a shadow inside its edge. |

All three retain the actual 16-DIP curve. No center zoom, RGB split, fixed
wash, nested material, or label backings. The body clarity comes from a
continuous physical optical profile, not independent rings. For the 64-DIP
compact launcher, the Rolled/Lightfield/Depth shoulders are about 19/10/16
DIP; they cap at 68/42/62 DIP for the 418-DIP expanded fixture. Frost targets
are 1.90/2.15/2.05 DIP respectively. The small divergence is deliberate:
lensing, directionality of light, and exterior separation distinguish the
studies, not a shift from clear to very frosted.

The historical shoulder drove the source toward the interior quickly enough
that the signed mapping could reverse within the bent band. The prototypes
use a finite incidence ramp, with a quintic transition to the body and a
smooth vector normal through the corner. Signed map measurements report
**source displacement in DIPs** and a **Jacobian determinant**, not the
difference between two pixel values. Exterior lighting takes a handful of
low-frequency neighboring samples, estimates the local light imbalance, and
keeps glint, body, and shadow separate. There is no sample or capture readback
in any running app; the test only reads its own synthetic output.

Apple's [design walkthrough](https://developer.apple.com/videos/play/wwdc2025/219/?time=381)
describes changing thickness, scatter, highlights, and shadow across sizes.
The [Control Center reference](https://support.apple.com/guide/mac-help/quickly-change-settings-with-control-center-mchlc9d0e1f2/27/mac/27)
illustrates how one panel relates to actual controls, not how to recover
Apple's private optics constants. These are Nex-native design hypotheses.

## Review the evidence

In the GitHub `nex-glass-studio-<revision>` artifact, read the wallpaper
sheets top to bottom: unmodified source, #738 reference, Rolled, Lightfield,
Depth. The moving-light comparison shows three successive frames of a lamp
passing *outside* the sheet; it is not an animation from the user's screen.
Measure center-to-edge bending, center clarity and level falloff, not specular
brightness alone. The text-free sheets isolate the material, not a redesign of
the launcher controls. Separate tests exercise the existing bare foreground
tones against flat light, flat dark and split backgrounds.

Run the offscreen check on Windows:

```powershell
$env:NEX_TEST_GLASS_STUDIO_DIR = Join-Path $PWD 'artifacts/glass-studio'
cargo test --locked -p nex --lib --no-default-features --features gpui-panel glass_studio_warp_maps_light_shadows_and_publishes_comparison -- --nocapture
```

Windows tests cover compact and expanded at 100%, 125%, and 150% for signed
displacement, diagonal continuity and fold rejection. At 125% they verify
bounded contact falloff (separate from the body), contrast, absence of
colored fringes on gray, and glint motion across a moving external synthetic
lamp. The output is not evidence of live-window motion, a Windows driver's
color behavior, Explorer, input hit regions or capture exclusion. If a
direction warrants a live implementation later, preserve consent, verify the
existing capture gate and measure the final window with synthesized content in
an authorized disposable desktop before enabling anything. In particular,
never infer a functioning or click-through native shadow from this padded test.
