# Native shell Glass preview

Integrated preview of the #744 Launcher study, #746 Dock and #747 AppBar
candidates, not a release. No new umbrella capture flag. Check each window
with only its own explicitly enabled capture choice. Extract the exact inner portable ZIP; do not run the installer.
Use `NEX_SKIP_STARTUP_SYNC=1` in each test launch.

| Target | Capture-free behavior | Opt-in on a disposable desktop with generated content only |
| --- | --- | --- |
| Launcher | Glass uses clipped native Acrylic, or solid if Windows refuses transparency | **Settings → Appearance → Allow display capture for Launcher Glass** permits monitor capture. The default lens is Liquid. |
| Dock and group/right-click picker | Glass gives clipped native Acrylic without the separate display-capture choice, or solid when Windows refuses transparency. | **Settings → Appearance → Allow display capture for Dock Glass**. See [Dock checklist](gpui-dock-glass.md). |
| AppBar strip | Wallpaper shows through a quiet tinted strip, with no foreground or cursor sampling. | None. The strip intentionally does not refract. |
| AppBar popovers | Clipped Acrylic or solid; the controls still work. | **Settings → Appearance → Allow window capture for AppBar Glass** permits only the previously focused qualified app window while the popover is open. **Allow display capture for AppBar Glass** selects the dropdown's monitor instead, even with window capture enabled. See [AppBar notes](overlay-and-glass.md). |

AppBar's window-only preview accepts one qualifying app behind the dropdown.
Dock uses the composed display, independent of the focused app, with a separate
Settings consent. Neither captures cursor pixels. Each authorized session
requests a borderless presentation through Windows. Verify the indicator
remains if Windows denies permission and disappears when allowed. Test
each surface independently with no other capture app running.
Move a light window across a dark backdrop and check that text eases
between colors without flashing an opaque panel or tinting the center.

## Windows pass/fail
- [ ] Start **without capture flags**, with all four capture settings off. In Settings choose Glass, save, enable
  Dock and AppBar and close Settings. With normal Windows contrast and
  transparency enabled, expect frost on the Launcher, Dock and AppBar
  dropdowns, and translucency through the narrow AppBar strip. Open the
  compact Launcher, type to expand and open All Apps. These use the same
  rounded frosted shell; there is no monitor capture.
- [ ] Turn Windows transparency off. All three faces should become solid but
  remain usable. The Dock's picker gap still passes clicks, and AppBar
  reservation, keyboard and outside-click behavior are unchanged.
- [ ] On a disposable synthetic desktop only, opt in to one renderer at a time:
  verify rounded contours at 100%, 125% and 150%, narrow consistent single
  line bends, readable bright/dark ink, no duplicate Nex/cursor image, and
  capture stopping on hide or invalid source. Acrylic fallback is not live refraction. The opted-in Dock can refract wallpaper and overlapping app windows.
- [ ] Alt+Tab between apps and activate an icon on a stationary Dock. Confirm
  the strip stays live. Cross a grouped icon in under 140 ms, then pause on
  it. Only the pause should open a picker. Check right-click and drag out.
- [ ] With only AppBar window capture enabled, check the fallback over wallpaper.
  With AppBar display capture enabled, open Calendar and Sound across two
  windows. Hover, click and drag the volume control. Check for a steady lens
  and no reflected menu or cursor. Dismiss and verify capture stops.
- [ ] Compare the default Liquid lens with the archived `classic-unfolded`
  and `classic-corner` Launcher profiles through compact → results → compact.
  Watch a thin diagonal at the rim and confirm the center stays registered.
- [ ] After testing, disable all four permissions and remove any process
  overrides before restarting. The legacy Launcher and AppBar preview
  environment variables independently grant access for the process lifetime.

WARP checks use generated pixels only. A passing package, unit test or
cross-compile is not a live Windows compositor or capture-lifecycle check.
