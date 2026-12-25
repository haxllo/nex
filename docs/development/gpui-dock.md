# Native opaque dock comparison (CIQ-365)

This opt-in moves the running-app strip and grouped-window chooser to a nonactivating GPUI tool window on the **existing** native launcher loop. The default dock stays WebView-based. Choose a Black or White panel background; the material renderers have not migrated.

```powershell
git fetch origin
# Switch to the PR branch and stop any running NexUIProcess before starting this build.
cargo build --locked --release --no-default-features -p nex-ui --bin NexUIProcess --features nex/gpui-panel
$env:NEX_GPUI_SPIKE_ONLY = '1'
$env:NEX_APPBAR_DOCK_PREVIEW = '1'
$env:NEX_GPUI_NATIVE_DOCK = '1'
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
& (Join-Path $target 'release\NexUIProcess.exe') --foreground
```

**Which renderer am I testing?** Look for `[gpui] native opaque dock shown after current frame` in the Nex UI log. The WebView owner instead logs `[dock] WebView dock visible for current presentation`. Logs record renderer changes, not every hover or hide. One resting dock should appear. If GPUI fails, the first current frame does not arrive before the deadline, or the validated client cannot be unveiled, the coordinator replays the latest window snapshot into the WebView dock. A working fallback is not evidence the native dock rendered. The other launcher and Settings surfaces have their own renderer selection.

**Explorer stays available.** The `=1` comparison never hides the Windows taskbar, even with a saved replacement preference. `NEX_APPBAR_DOCK_PREVIEW=replace` remains exclusively the existing recovery-capable WebView flow from #606. A native frame, a blocked renderer, or a merely created HWND cannot acquire that lease.

### Local Windows acceptance

Use disposable editor windows with no unsaved work. Tick each passing item; mark a failure with the renderer log, panel color, display scale and observed result.

- [ ] With auto-hide off, no top bar required, open an editor and keep typing. The strip appears without stealing focus or creating a taskbar/Alt+Tab entry. A 60-DIP strip sits six logical pixels above the work-area edge; button/icon/active dot are 40/26/4 DIP. Repeat at 100%, 125% and 150%, including 1920×1080 at 150% and a differently scaled monitor if available. Black and White both have readable labels and a visible active indicator.
- [ ] Open two titled windows of one app. One app icon shows a count; hover opens that app’s list. Click a title, middle-click an app icon, and close one **empty test window** from its ×: only the intended window activates, minimizes or closes. The app slot stays stable as focus changes. Where there are no eligible windows, expect “No running apps,” not a blank dock.
- [ ] Right-click a single window. Check that Minimize, Maximize and Restore follow its current state and supported controls, and that Close window appears only once. Right-click a group with many windows: scroll the titles, check that group commands stay below the list, and try Minimize all and Restore all. Only try Close all windows on disposable windows.
- [ ] Try switching desktops, closing a test window, or opening search while a button is held. Releasing after the transition must not act on an old window, a newly reused slot, or a window on another desktop.
- [ ] Open search by keyboard on the very first attempt. Type immediately, then dismiss. Only the launcher is visible while searching and exactly one dock returns afterwards. Repeat from two different apps, including quick opens and dismissals: the foreground dot should be on the app that regained focus, without waiting for the next window scan. Alt+Tab between already listed apps and verify that the dot follows focus without shifting slots. Fullscreen suppresses the dock; leaving fullscreen restores it without moving keyboard focus.
- [ ] With Dock auto-hide off and a maximized app open, the bottom work-area strip is reserved so the app stops above the Dock; clicking where the Dock sits never reaches the Dock over the app. Turn auto-hide on or disable the Dock and verify the reserved bottom margin clears.
- [ ] With Dock auto-hide on, the bottom edge reveals the strip; leaving it hides it after the dwell. With the separate **#607 / PR #608** fix included, hover a long chooser above the normal keep zone: it stays open over its visible rows, hides once outside, and its old rectangle cannot reopen it. For a single-app chooser, put a disposable editor behind the dock and click a transparent side margin beside the strip. The click must reach that editor, not the dock.
- [ ] Restart with only `NEX_GPUI_NATIVE_DOCK` removed: the WebView dock still lists and activates the same apps. A Glass or Acrylic background also uses the WebView dock. Finally remove the other two flags and restart to restore your normal configuration. No Explorer mutation is needed to run this checklist.

The host validates both the current dock presentation and exact window identity. A press on a recycled slot is canceled. Runtime publication remains authoritative; the native view reads cached PNG and model data, not WebView DOM or IPC. The cold tool window is prepared while cloaked. Real client geometry, a current model, and a post-render callback must all agree before uncloaking. Native foreground highlighting is seeded from the current Windows foreground owner and refreshed on the existing 50 ms host watchdog only while the dock is active. A change repaints the dot without enumerating running apps or decoding icons. The same watchdog handles the frame deadline; there is no extra renderer thread or per-turn timer.

The optional Windows DWM smoke test exercises a disposable **cloaked** tool window (no user apps or taskbar are changed):
```powershell
cargo test --locked -p nex --lib --no-default-features --features gpui-panel prepared_tool_is_not_foreground_hit_testable_or_in_the_taskbar -- --ignored
```
A successful smoke test or cross-compile does not establish live visual or focus parity.
