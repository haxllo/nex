# Native shell Glass preview

Integrated preview of the #744 Launcher study, #746 Dock and #747 AppBar
candidates, not a release. No new umbrella capture flag. Check each window
with only its own explicitly enabled capture choice. Extract the exact inner portable ZIP; do not run the installer.
Use `NEX_SKIP_STARTUP_SYNC=1` in each test launch.

| Target | Capture-free behavior | Opt-in on a disposable desktop with generated content only |
| --- | --- | --- |
| Launcher | Glass uses clipped native Acrylic, or solid if Windows refuses transparency | `NEX_GPUI_LAUNCHER_GLASS_PROFILE=classic-unfolded` plus existing `NEX_GPUI_LAUNCHER_MATERIALS=allow-monitor-capture` explicitly permits monitor capture. `classic-corner` stays the comparison image. |
| Dock and group/right-click picker | Glass gives clipped native Acrylic without the separate display-capture choice, or solid when Windows refuses transparency. | **Settings → Desktop → Allow display capture for Dock Glass**. See [Dock checklist](gpui-dock-glass.md). |
| AppBar strip | Wallpaper shows through a quiet tinted strip, with no foreground or cursor sampling. | None. The strip intentionally does not refract. |
| AppBar popovers | Clipped Acrylic or solid; the controls still work. | `NEX_GPUI_APPBAR_POPOVER_GLASS=allow-foreground-window-capture` permits only the previously focused qualified app window while the popover is open. See [AppBar notes](overlay-and-glass.md). |

AppBar's window-only preview accepts one qualifying app behind the dropdown.
Dock uses the composed display, independent of the focused app, with a separate
Settings consent. Neither captures cursor pixels or suppresses the Windows
capture indicator. Verify each consent independently.

## Windows pass/fail
- [ ] Start **without capture flags**, with the Dock capture setting off. In Settings choose Glass, save, enable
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
- [ ] Compare `classic-unfolded` against #744 and `classic-corner` baseline
  through compact → results → compact. The shell changes do not change the
  Launcher shader, profile defaults, or monitor-capture consent.
- [ ] After any opt-in preview, turn the Dock setting off or quit and remove the relevant preview flag before returning to the ordinary session. Settings, installer and updater are out of scope.

WARP checks use generated pixels only. A passing package, unit test or
cross-compile is not a live Windows compositor or capture-lifecycle check.
