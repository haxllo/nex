# GPUI migration

Status: in progress. On the migration branch, the Windows ZIP and installer
scripts now default to GPUI. Public tag releases still explicitly package
WebView2. Builds with `gpui-panel` use the native Launcher by default. Tracking issues are
GitHub #526-#538 (Linear CIQ-355-CIQ-367) in the **GPUI migration** milestone.

## Packaging on the migration branch

From the repository root, run `scripts/windows/package-windows-artifact.ps1`
and then `scripts/windows/package-windows-installer.ps1`. No GPUI flag is
needed. The installer consumes the matching stage and checks its renderer,
version, channel and executable hash before compiling. Use `-LegacyWebView`
on both scripts only when building a legacy package; build it in a separate
output directory to keep it away from the GPUI stage.

The Windows verification workflow builds the ordinary GPUI ZIP and installer,
checks the three extracted executables against the manifest, and runs the UI
executable's CLI smoke test. It uploads verification artifacts only. No change
to the public release renderer, signing, installation or publication is made by
that workflow. The GPUI package builds the UI and indexer against the same
native core with `--no-default-features --features nex/gpui-panel`. Wry and
WebView2 bindings are optional dependencies selected by the legacy build only.
CI checks both Windows dependency graphs before compilation. The legacy assets
and Chat remain available in the explicit WebView build; Chat is not moved to
GPUI.

## Why

The panel is the product's whole visible surface, and it is currently HTML in a
WebView2 control. GPUI renders natively on the GPU, opens the window in ~0.3 s,
and costs a fraction of the memory:

| Metric | WebView2 panel (master, measured 2026-12-09) | GPUI window |
|---|---|---|
| Working set, UI side | ~534 MB (118.9 MB process + 415.2 MB across 7 webview processes) | ~43 MB |
| Event loop | tao owns the main thread | GPUI owns its own thread, tao keeps the main one |
| Warm show | - | zero repaints; the DComp surface is retained |
| Warm keystroke-to-render | - | 14.5-21.5 ms (release, vsync cadence) |

These are one-machine numbers from the spike (#526); re-measure before quoting
them as final.

See [native Now Playing and the Windows comparison checklist](gpui-media-switcher.md) for the media source switcher.

## Where the code lives

Everything is gated by the `gpui-panel` feature in `apps/core`, off by default:

- `overlay/gpui_host.rs` - the GPUI application, its window, Win32 styling and
  the show/hide mirroring.
- `overlay/gpui_theme.rs` - design tokens ported from `style.css`, with
  `with_glass_ink` for the runtime `color-mix` rules.
- `overlay/gpui_widgets.rs` - panel primitives (icon slot, pill, result row,
  search field).
- `overlay/icons.rs` - the shared icon cache; `load_batch_off_thread`,
  `removal_epoch` and `holds` exist for the GPUI view and are feature-gated.

## AppBar and dock migration (CIQ-365)

Use `appbar-dock` as the behavior reference, not as a branch to merge wholesale.
Chat is deferred. Carry the shell contract and the running-window behavior over
before replacing the renderers:

1. **Shell foundation.** Ready bar owns one AppBar reservation; fullscreen,
   failure and shutdown release it. Preview the existing top bar and dock
   beside the GPUI launcher without hiding the Windows taskbar. The launcher
   remains the only focus owner when open.
2. **Opaque native UI.** Port the top bar and dock in separate PRs. Keep Win32
   placement, shell/work-area polling and window actions with the host. Expose
   typed status, running-window identities and actions to GPUI without giving
   the view authority over Win32 actions. The [native AppBar](gpui-opaque-bar-preview.md)
   has no runtime WebView fallback; the dock keeps its recovery path.
3. **Materials.** Acrylic first after the native window lifecycle checks pass;
   liquid glass is a separate effort. Existing materials on the legacy renderer
   are not replaced by this integration. Tray overflow and multiple native bars
   have separate acceptance criteria.

Choose an opaque appearance and start a new process with
`NEX_APPBAR_DOCK_PREVIEW=1` alongside `NEX_GPUI_SPIKE_ONLY=1`. The dock preview
works independently of the top bar; enable `bar_enabled` to test the bar as
well. A GPUI build uses the native AppBar with or without launcher flags.
In a GPUI build the comparison Dock is also native, and does not hide
Explorer. With auto-hide off the dock
sits above its monitor's work-area edge and displays an empty state if no apps
are running. With auto-hide on, move the pointer to the work-area edge on the
dock's monitor. The Windows taskbar and Nex tray icon stay available.
In a feature-off build the WebView preview can retry a failed start twice;
hiding or entering fullscreen cancels those retries. The comparison
override is deliberately non-owning and disables the Settings switch.

**Live Desktop settings (CIQ-411).** Without a preview override, both GPUI
and feature-off builds use `dock_enabled` independently of `bar_enabled`.
The old `taskbar_gate_enabled` key is honoured only if no explicit Dock
choice exists and the original launch mode allowed that key: a feature-off
legacy launch with AppBar already enabled, or the old explicit `=replace`
preview without conflicting native flags. Neither AppBar availability nor
the act of saving a setting can grant Explorer takeover. The Dock choice
uses the native Dock on a normal GPUI launch with **any** panel background,
without Dock or Launcher preview flags. A build without GPUI keeps its
recoverable WebView Dock. The non-owning comparison mode is unchanged. Check the live status under **Settings → General → Desktop**:
a lease request is not reported as hidden until Explorer visibility agrees.

Windows checklist: Win opens focused search from the dock; Escape or outside
click returns to the previous dock state; a maximized app leaves space for
the strip; fullscreen gives the edge back; repeated fullscreen cycles do not
accumulate a top gap; disabling the bar and normal quit leave no reserved
strip. Compare 100%, 125%, and 150%, including 1920×1080 with taskbar visible.
The comparison preview (`=1`) deliberately does not hide Explorer. To test
**WebView dock replacement** specifically, start in a disposable
single-monitor profile without preview flags using a build without
`gpui-panel`. In **Settings → General → Desktop**, enable **Dock**,
leave **Auto-hide Dock** off, and save. Test with AppBar off and on.
The WebView Dock requires a current, painted, hit-testable Restore button
(even with no apps). Size timeout alone is never readiness. Every replacement
also requires the tray owner to register **Ctrl+Alt+Shift+F11** and acknowledge
the current session. The tray itself is inaccessible inside a hidden taskbar:
the registered shortcut works independently of the menu and launcher. It and
the Restore actions disable Dock. A collision, missed heartbeat or a failed
visible renderer cannot authorise hiding Explorer.

One non-elevated child opens an anonymous lifetime pipe on first takeover;
it changes only Explorer's taskbar windows and auto-hide preference after
saving the original preference. No installed service, elevated helper, or
permanent Explorer setting is needed. Disconnect/normal exit restores; a dead
page or stalled UI loses its lease. If the entire Nex process tree is forcibly
killed, the next launch restores the durable journal before any reacquisition.
A launcher, full-screen app or auto-hidden Dock keeps the lease while the
independent route and existing UI watchdog remain healthy. A returning Dock
gets a bounded first-paint grace period, not an indefinite exception. A new
session cannot reuse stale receipts. Multi-monitor setups fail open because Windows auto-hide
is global and Nex has only one dock. An additional monitor restores all
taskbars. Turn **Dock** off and save to leave replacement mode.

### Native Dock design preview

The opt-in, opaque GPUI comparison and the recovery-capable WebView Dock are
separate. The GPUI comparison has a fixed **All apps** rail and a horizontally
scrollable track for running groups. A wider marker identifies the foreground
group; dots mark other running groups. The window picker adds readable titles
and separate close controls without moving the bottom strip. The open menu and
strip form one top-hat union silhouette with no gap and one shared rim; its
fixed width matches a three-slot Dock (163 DIP at 100%), centered above the
strip for every group count, and the Dock strip itself keeps its width and
position. Areas outside the union stay click-through; a short dismissal grace
lets the pointer leave safely. Right-click keeps that group selected while
passing other icons.
A right-click picker closes on an outside mouse-down or a foreground change.
The existing click-away observer does not consume the click. Hover-only pickers
also close after 250 ms outside. The close target and glyph stay fixed.

The native strip is 56 DIP (56/70/84 physical pixels at 100/125/150%), while
the picker and remaining app track are capped to the actual monitor work area.
The strip's screen anchor is calculated before widening the chooser, and
the artwork and hit region agree on the same physical-pixel inset.
The inventory retains decoded artwork for the last observed running groups
across idle or auto-hide. GPUI reads those bytes from its snapshot rather than
depending on the launcher cache still holding them when the frame arrives.
The comparison does not acquire a desktop taskbar lease or replace Explorer.
Dock paint and input acknowledgements are scoped to both the presenter and
its current epoch. Native comparison paint cannot authorize WebView taskbar
recovery; falling back to WebView starts a fresh epoch.
The preview launcher flags and solid panel requirement still apply.

### Native taskbar replacement (CIQ-423)

Choose any panel background, then launch the GPUI build in a disposable
single-display Windows profile. Clear the Launcher and Dock preview flags;
enable **Dock** in Settings → General → Desktop. The native Launcher, Dock
and AppBar share one GPUI application. With a WebView launcher rollback the
desktop loop starts only when a native desktop surface needs it.
No permanent Restore button is added. **Dock Off** is the normal restore
route; **Ctrl+Alt+Shift+F11** remains the independent emergency route.

The first show must be painted and interactive before Nex can hide Explorer.
If the launcher or a fullscreen app is in the way, acquisition waits.
With Auto-hide on, the first show can appear briefly to verify the Dock;
subsequent reveals must not bring the Windows taskbar back. Native owner
replies use the existing GPUI message loop, including when the Dock is
concealed. The shared lease still requires the tray shortcut response and
UI watchdog. A lost native owner, moved display or DPI, or missing returning
frame restores Explorer rather than handing a native lease to WebView. After
changing the display or DPI, turn Dock off and on to start a fresh session.
The old `NEX_GPUI_NATIVE_DOCK_REPLACE` and `NEX_GPUI_NATIVE_DOCK` variables
no longer select a renderer. A GPUI build does not create a WebView Dock.
Settings remain the normal opt-in; the non-owning comparison preview stays
non-owning.

**Clocked Dock transitions.** Opening or closing a running app animates the
strip width and slides the app slots over a 160 ms ease-out transition; the
closed icon fades out. The window keeps the larger pre-transition strip until
the transition settles, and clipped Acrylic follows the drawn strip while live
optical Glass re-clips its sheet in place from the retained backdrop. The
transition is skipped when Windows animations are off or while the window
picker is open. The Launcher animates its client height on the same curve
(top anchored, intermediate live-lens plans), Launcher view switches crossfade
over 135 ms, Dock picker content settles over 160 ms, and AppBar dropdowns
open over 140 ms; closes are immediate so the lower lens/Acrylic layer is
never exposed as a blank panel. Clicking empty AppBar strip space dismisses
the active dropdown; clicking a bar button keeps its own close/reopen path.
Every right-hand native AppBar panel shares the calendar panel's right-aligned
work-area edge, while the Nex menu stays anchored at its own left-side control.
Native Dock All apps and the AppBar Search control carry a per-show entry
source through the normal Launcher runtime, host and GPUI generation. They
morph a small rounded sheet into the full client from the bottom or top, over
150 ms, with a short 16-DIP directional lift/drop instead of a long slide
across the work area; the sheet itself still grows from its bottom or top
anchor. All Apps starts with a 44 DIP tile. Search starts with a 24 DIP
high capsule matching the compact or regular AppBar search width. The client
and swap chain stay at the final size, keeping text at its native resolution.
A private Win32 timer samples the elapsed 150 ms smoothstep for both geometry
and opacity. The first qualified frame is transparent. Render posts a tick
to start the clock once that frame is ready.

Glass schedules a GPUI repaint when the worker presents the matching lens
revision. The owner continues processing input while the GPU works. It skips
intermediate samples if the last frame is still pending and always honors the
exit deadline. Escape reverses the last applied bounds and opacity without a
full-size flash. Reversal targets the original travel endpoint even partway
through opening. A compatible reopen uses only the remaining travel time.
During directional frames the live Glass renderer keeps one compiled lens
shader, ink classifier and palette watch per show, rounds its render-target
capacity up so the morph does not allocate D3D textures every frame, and keeps
the ink tone instead of compiling a shader + blocking GPU readback per frame.
The existing live lens retargets in place; pending Glass remains transparent
and skips motion if it misses the 300 ms qualification budget. Input, changed
height or display policy cancels the transition; keyboard focus is acquired
on the original show path. Hotkey, tray and Nex menu entry preserve their
existing immediate placement. Ordinary dismissal of a directional session
reverses from its current applied sheet toward the same centered source.
The validated native foreground-departure route uses the same visual exit
as the outside-click hook, preserving the clicked application's foreground
regardless of which event owns dismissal. Native input is disabled immediately;
the owner verifies enabled state, keyboard focus and mouse capture readback
before starting the visual clock. `WindowFromPoint` is diagnostic only: on
Windows 11 it can still return a disabled HWND owned by the calling thread even
though Windows no longer routes user input to it, so it must not veto the
reverse. The foreground HWND can likewise temporarily still identify the
disabled launcher while Windows dispatches the outside click; it is also
diagnostic only. The owner
timer bounds the visual exit independently of render cadence; forced/sync hides, a direct session,
lost material/policy, or a failed input handoff hide at once. An interrupted
same-source/same-monitor/same-size reopen may reuse geometry and opacity,
never the prior capture receipt. Windows reduced motion skips both directions.

In Glass mode the AppBar strip gets a capture-free frosted Desktop Acrylic
body and a unified SF-style stroke icon set (search, network, sound, privacy,
Control Center, chevron). Control Center uses four grouped surfaces at 300 × 355 DIP.
Wi-Fi and Bluetooth share the left group. Media metadata opens Now playing,
with session-bound transport and output volume. Idle media retains its slots.
Sound and Display share 22 DIP capsule rails, and a labelled 4 × 2 grid
holds Focus, Mic, Cast, Mixer, Task View, Dock hide, Settings and More.
More groups system actions and direct Windows utilities.
The radio icons toggle only uniquely bound
controllable radios, while their label opens the complete details. Output mute,
output selection, microphone mute, app mixer and dock auto-hide use existing
checked device/configuration receipts. Media transport uses the presented
session identity; the media and Focus sample worker never blocks the AppBar heartbeat.
Focus and Night Light open Windows' documented settings pages, Cast and Task
View invoke documented Windows shortcuts (settings fallback when injection is
refused), and the Nex settings control opens the existing native dashboard.
No fake active state or toggle is shown for these routes. Unsupported radios,
outputs, brightness, microphone and media retain their positions with inactive
controls or explicit unavailable states; settings/details remain available.

Home uses one popup HWND and one consented capture source, with four
independent rounded sheets and per-sheet ink votes. The physical tile geometry
is shared by GPUI, native antialias-conservative input contour, optical capture
and clipped Acrylic. Gaps are actual transparent desktop, not a hidden hit
surface; the fallback clips Acrylic to the same tiles (or paints solid tile
faces if unavailable). The ordinary single-sheet details share the same typography, icon vocabulary,
hover/press feedback and a Back button following the route stack. The strip Sound and Network shortcuts
enter the same detail pages and can return Home without opening another HWND.
Sound separates playback outputs and master volume from Mixer (microphone,
input endpoints and per-app sessions); display has physical-monitor brightness,
Dock auto-hide, actual battery status when present, and Windows power settings.
Only actual Wi-Fi/Bluetooth links are labeled connected. Radio failures keep
observed On/Off and display bounded feedback rather than silently flipping state. Pairing/joining networks,
Focus and Night Light use their explicit Windows management routes; Nex does not
invent capability or request extra location permissions on popup open.
Calendar and Notifications share one clock popup and two keyboard-accessible tabs, retain scoped exact-row
dismissal, and expose real date/time, system notifications and privacy settings.
The butterfly opens Workspace. Game mode waits for configuration readback.
Playback and microphone rows reserve identical icon and checkmark space.
The worker checks the previous and requested endpoints before calling
IPolicyConfig. Only the observed Windows default receives the checkmark.
An unconfirmed request shows “Not confirmed” after two seconds. To test,
switch between real devices in both directions and change the default from
Windows while the popup stays open. The CI interface probe opens and
releases the policy client without changing any device.
Focus uses FocusSessionManager.IsFocusActive when supported. Microsoft limits
session start and stop to authorized applications. Focus and DND are distinct.
Night light opens the Windows management page. The published backup schema
does not establish a supported mutation API. No schedule data is written.
Hover is transient; the focus outline appears only during keyboard navigation.
The same device-bound slider gesture survives status-only refreshes, not a changed
hardware receipt. Moving
between Home and details keeps the strip anchor and keyboard return route.
The Launcher’s 160 ms easing, physical rectangle interpolation and native
contour code reveal the actual material from the strip anchor or selected tile.
Home keeps the returning tile stable and reveals siblings inside their slots.
Reduced motion skips the reveal. Backspace and Left return to
the previous page (slider arrows adjust the value). Escape dismisses the popup.
A route publishes a new optical plan once. A live, still-authorized source
can reclip in place. Otherwise it retires and qualifies a new plan. A short/narrow monitor
gets the full scrolling list instead of clipping or silently dropping controls.
Check all four material selections at 100/125/150%, radio and endpoint changes,
disabled hardware, media session changes, Home→detail→Home, click-through gaps,
repeat opening and reduced motion. The strip remains capture-free.

The AppBar shows the foreground app's executable name after the Nex menu on
the left, and groups every status item in one right-hand cluster like the
macOS menu bar — network, sound, active privacy indicators, Control Center
with the compact battery glyph, divider, clock — while the left holds the Nex
menu and the search pill stays centered. Sound and privacy items are icon-only
with stateful tooltips (device name on Sound, exact battery percentage on
Control Center); inline "Mic in use" and output-device labels were removed
so activating privacy never shifts or stretches the strip. Launcher footer
buttons share the pressed state. Camera and microphone privacy indicators are buttons that
open the matching Windows privacy settings page. Their state comes from live
Core Audio capture sessions (microphone) and the Media Foundation sensor
activity monitor (camera) on a dedicated privacy worker, with the
CapabilityAccessManager registry as fallback; this keeps them working on
Windows 11 26200+, where the registry usage times are no longer updated.

**Material-independent Dock.** Check the current-run line
`native dock shown after current frame`, not just the Settings choice.
The GPUI strip and window picker share one [Acrylic](overlay-and-glass.md#desktop-acrylic-in-gpui)
receipt for two compositor clips and a disjoint input region, without a
second decorative fill. They stay solid on
unsupported systems and for Glass. There is no Dock capture. A successful compositor
commit alone does not establish working blur on the live Dock.

Start on Acrylic with the AppBar off, then switch Black → Acrylic → White →
Glass without restarting. On supported Windows 11 configurations only
Acrylic should blur a moving window behind both faces.
Check that focus, menu placement and taskbar ownership stay intact. Check
the 16-DIP corners and the clear, click-through 8-DIP gap over an editor at
100%, 125% and 150%. Auto-hide and reveal the Dock, then verify Dock Off
and emergency recovery separately.

Opening Nex Settings from All Apps pauses native Dock presentation only
during the window handoff. The first-frame timeout starts after Settings
finishes opening, not while WebView2 is starting. If Settings fails to open,
the handoff ends and Dock can still reappear. Existing watchdog and recovery
checks continue to apply throughout.

## Native Settings (#535)

Settings is a regular window on the same GPUI application as the other
native surfaces. No additional flag is needed. **Desktop** controls AppBar, Dock,
auto-hide, sign-in and recording the launcher shortcut. **Launcher** controls appearance, idle layout, grid
and Quick Launch. **Search** controls the default mode, files/folders,
result limit, query syntax and provider. The editor sends only changed
fields to the existing runtime validator and atomic save path. A saved
preference is not evidence Windows has hidden its taskbar: only the live
Explorer readback permits the hidden-state label.

**Folders** uses the Windows folder picker (including typed paths) and an
explicit Paste path action. Remove affects only the list of indexed roots,
never files. Saving goes through the same validation, filesystem checks and
config write. Only a successful roots change starts a serial background
status poll. A failed status request never means the index is up to date.

The existing raw-input recorder serves a single foreground Settings window.
Focus loss, Escape, cancellation and close release the lease. A recorded
shortcut remains a draft until Save. In GPUI builds the Settings controller,
`settings.html`, `settings.js` and both asset routes are compiled out,
including during launcher comparison and explicit launcher rollback.
The latter starts the desktop loop lazily even if Dock and AppBar are off.
A failed cold open releases the hotkey and Dock handoff instead of creating
a page. Only the feature-off build retains the Settings WebView. Wry and
Tao are still compiled for other routes.

Windows checks at 100%, 125% and 150% with `NEX_SKIP_STARTUP_SYNC=1`:

- Open Settings from the launcher with an editor behind it. Look for
  `[gpui] native Settings opened`. Without clicking Settings, Tab must move
  its focus immediately; the editor must not take focus back.
- Open from the tray with the launcher hidden. Minimize while editing, then
  choose Settings again: one restored foreground window, same draft and
  immediate keyboard input. Switch back to the editor during a status update;
  no later activation or focus retry should pull you out of the editor.
- With AppBar and Dock off, repeat from the tray in a fresh launch.
  Closing native Settings restores the launcher hotkey.
- Check Tab, Shift+Tab, Space, Ctrl+S, Escape and the titlebar close button.
  Revert must not write; a failed save must keep edits available to retry.
- Save Desktop changes independently. With Dock already enabled, use
  Ctrl+Alt+Shift+F11 during an unsaved grid edit: the taskbar returns,
  Dock switches off and saving the grid change must not re-enable Dock.
- Record and cancel a shortcut; Alt+Tab during recording. Other windows'
  typing must not be captured. Close while holding Win, then release: no
  launcher flash or stuck key, and the next launcher shortcut works normally.
  Save a different shortcut, check it, then restore the original.
- Add a disposable folder, try a duplicate, save, reopen and remove it.
  Check the index status, then verify no file was removed. Repeat with
  a quoted folder path using Paste path; reject a relative or missing root.
- Save and reopen Launcher and Search changes. Check Save and close,
  Keep editing, and Discard; the launcher hotkey and Dock must recover.

## Window ownership (CIQ-357)

- Without the `gpui-panel` build feature, the Tao/WebView2 launcher is unchanged.
- In a GPUI build, no launcher flags are needed. The native GPUI HWND owns visibility,
  size, focus and hit testing. The host does not create a launcher WebView or
  wait for a page-ready/painted message. The hidden Tao HWND is still required
  for raw input, instance messages and auxiliary windows. The GPUI Dock
  also stays native. GPUI builds exclude the legacy page constructor and embedded
  HTML, CSS, and scripts; feature-off builds still include their full legacy UI.
  A rejected placement cancels only that open;
  the next hotkey retries in GPUI. Terminal owner loss keeps the tray available
  and restores the Windows taskbar without changing the saved Dock setting.
  It never switches renderers. Restart Nex to try the native owner again.
  The native launcher uses clipped Windows host-backdrop Acrylic without capture.
  Glass remains solid unless the explicitly consented
  [native launcher material preview](overlay-and-glass.md#gpui-launcher-preview)
  is active. This does not opt the Dock or the AppBar into monitor capture.
- GPUI builds ignore old `NEX_GPUI_SPIKE_ONLY` and `NEX_GPUI_SPIKE` route
  variables. There is no Launcher rollback or comparison window. GPUI owns
  window placement; it no longer tracks a hidden Tao window’s geometry. A lost
  shared owner cannot start a second GPUI application or transfer a taskbar
  lease. This does not change builds compiled without `gpui-panel`.

All four native Launcher backgrounds share the 16-DIP contour of
the native Dock: 16/20/24 physical pixels at 100/125/150%. GPUI paints the
antialiased edge and a single one-physical-pixel hairline. The native input
region follows visible coverage without swallowing clicks through the clear
corners. If the composition path cannot support the custom edge, Windows
retains ownership of the corners and border; there is no second stroke.
Changing materials never reinstates the comparison frame. If installing a
region changes window insets, Nex remeasures before revealing the launcher.

Each native show chooses the cursor's monitor and centers the 760 DIP panel
horizontally at the quarter-height work-area anchor. The search row is 60 DIP;
normal results reserve 417 DIP; grid rows grow to the content cap (557 DIP
including chrome). Height is clipped to the monitor work area with footer
clearance; on narrow screens width is clipped too. Typing does not switch the
anchor or monitor. DPI, work-area and display changes reapply the current
layout. Layout changes never request keyboard focus.

### Checking a Windows build

1. Build the UI with the `gpui-panel` feature and launch a **fresh**
   `NexUIProcess` with both launcher flags cleared and `NEX_SKIP_STARTUP_SYNC=1`
   for the test. Disable the optional Dock for this first check. Look for
   “no launcher WebView created” in the log. Cold-open via hotkey; type without
   clicking or reopening. Check IME composition and commit. No launcher
   page-ready/painted notification should be needed.
2. Escape and reopen quickly, then click outside and type in another app.
   No delayed reveal or focus retry should reclaim the keyboard. Reopen from
   the tray, then open Settings and the optional dock. Both auxiliary surfaces
   should work; closing the launcher should leave the dock in its resting mode.
3. At 100%, 125% and 150%, compare compact, list and grid at 1920×1080,
   including a taskbar. On differently scaled monitors put the pointer on each
   in turn before opening. The window should start on that monitor, grow
   without jumping, keep its footer clear, and not resize by dragging an edge.
4. Without material flags, start on Glass and then on Acrylic. Check the
   current log for `launcher owner=gpui background=Glass surface=solid`
   or `Launcher: clipped compositor Acrylic committed` on supported Windows 11.
   Switch Black → Glass → Acrylic → White
   and reopen at each step. Expect a readable native fill, consistent corner
   size and no `restoring WebView launcher` or `capture worker spawned`.
5. Old environments may still set `NEX_GPUI_SPIKE_ONLY=0` or
   `NEX_GPUI_SPIKE=1`. With either flag, expect the same single native
   Launcher and logs as the no-flags case.

For a read-only measurement on Windows, run
`./scripts/windows/check-gpui-owner.ps1` with the compact launcher closed.
Open it via the hotkey, then type a known app name when prompted. The probe
checks the **client** (not the outer HWND), keyboard focus, and expansion; it
does not send input or read the query. At 100%, 125% and 150%, compact should
measure 784×64, 980×80 and 1176×96 physical pixels, respectively, unless the
work area is narrower. Repeat once by typing immediately on cold open without
the probe, and confirm Escape or clicking outside does not steal focus back.

## Hidden launcher cadence (CIQ-359)

The shared host-state bridge is sampled at frame cadence while visible and
at most once per second while hidden between notifications. The native owner
synchronizes state immediately on show and does **not** poll the Tao window's
rect. Only the comparison renderer follows the visible WebView's geometry.
This does not replace the existing search/state bridge.

## Icon pipeline (CIQ-360, #531)

The page receives icons as base64 `data:` URIs inside the JSON state push.
The GPUI window never does: it reads PNG bytes and hands them to GPUI as
`gpui::Image` (`img(ImageSource::Image(..))`). The shared `IconCache`, its
fingerprinted disk tier and its invalidation are unchanged; both surfaces
read the same cache.

- **Warm icons.** On each poll, the view takes warm icons for result rows
  and compact pins from the shared memory cache.
- **Cache misses load off-thread.** One batch of at most 32 paths runs at a
  time on GPUI's background executor. It uses the same memory, disk, and
  decode chain as the WebView. A miss is retried after 5 seconds. The
  foreground never touches the disk or the shell.
- **Retention follows the cache.** GPUI drops icons removed or replaced in
  the shared cache and discards stale results from in-flight batches. The
  retention check does not touch LRU order.
- **Theme-aware app icons.** The cache extracts both variants where an app
  ships them: vendor pairs such as ChatGPT's `chatgpt-app-dark.ico` /
  `chatgpt-app-light.ico`, and packaged assets `altform-unplated` (dark surface,
  white glyph) versus `altform-lightunplated` (light surface, black glyph).
  Each GPUI `CachedIcon` holds the dark and optional light image; Launcher rows
  and Dock strip/leaving icons pick the variant from their effective
  `ThemeMode`, which includes the adaptive Glass ink tone. Unpaired icons alias
  the single default variant with no extra extraction. The icon disk entry
  stores both PNGs, and the WebView data-URI path defaults to the dark variant.
- **Clipboard thumbnails.** The view keeps thumbnail PNGs keyed by clipboard
  entry id for the current rows. Changed pixels refresh the image even when
  the PNG byte count is unchanged.
- **Base64 stays on the page path only.** `data_uri_unsent`, the `icon`
  and `clipboardThumbnail` JSON fields and the `ApplyIcons` push remain for
  the WebView until cutover (#538). Nothing GPUI-side decodes base64.
- **Full clipboard images** are not included in any row snapshot. The
  WebView only displayed thumbnails and copied on click/Enter; its unused
  full-image JSON field is gone. See the native reader below.

## Top bar presenter (CIQ-365)

The bar host builds a typed `BarPresentation` with the read-only machine
status, palette and tray-defined menu rows. The WebView consumes its JSON
projection; it remains the only bar renderer at this step. While shown,
setting changes publish on the next owner pass instead of waiting for the
10-second status poll or rereading devices. Hidden bars refresh on reveal.

The WebView host holds a renderer-independent `AppBarReservation` for its HWND.
Preparing a hidden window only positions it. A ready bar acquires the top edge;
repositioning never adds a second registration. Placement failure, fullscreen,
disable and teardown release it. Only the 30-DIP strip is reserved, not the
extra room for menus. This is shared Win32 plumbing, not a native renderer.

## Clipboard history and image preview (CIQ-362)

Open the Clipboard history action with harmless text and image entries.
The native panel uses four columns with 8-DIP gaps, variable-height text
and image tiles, and a stable scroll gutter independent of search grid mode.
Image tiles center-crop within their rounded border. A dedicated toolbar groups
back navigation and the title separately from actions and shortcut keys.
The editable search field stays focused. Arrow keys select by position;
Ctrl+Home/End jumps to the first/last tile. Click or Enter copies the chosen
entry through the runtime without recording it again. Use **Preview** or Space
on an image to fit the uncropped full-resolution capture inside a uniform 12-DIP
inset without copying it. Back, Escape or Space returns to the same history selection. From the grid,
Results, Tab or Escape restores the previous results and query. An outside
click still dismisses the launcher. Native geometry clamps both surfaces
to the current monitor's work area.

Full images are never sent as base64. The host mints a cache locator from the
clipboard hash, not a renderer-provided path. One worker reads and decodes
only the requested static PNG, with the capture dimension ceiling and a 32 MiB
file limit; a missing, corrupt or oversized image shows “Full image unavailable”.
Replies from an old show, row revision or query cannot replace the current
preview. Returning or hiding drops the full-size image. No preview content is
logged. The WebView fallback still uses its thumbnail grid and copy behavior;
expanding an image is a new native affordance, not a hidden WebView feature.

## Compact search bar (CIQ-361)

In compact mode the idle bar shows only pinned Quick Launch items beside the
search field, not the expanded feed's suggested items. Pins keep a fixed icon
size, with a blank slot while an app icon loads and fallback artwork on a
confirmed miss. The arrow buttons page through overflow without changing the
input width. Up and Down select pins; Enter launches the highlighted pin.
Clicking a pin launches that exact target. Explicit views such as clipboard
history still open the panel body.

For first-open search checks, start a fresh GPUI `NexUIProcess` without
launcher flags. Open the launcher once and
type a known app name without clicking the field or reopening. The GPUI field
writes the query into the shared snapshot before dispatch; the search worker
uses that snapshot to distinguish a live query from stale results after hide.
In GPUI-only mode there is no launcher WebView in the reveal path. An early
show or hide is queued until the native GPUI window is ready, and a delayed
focus retry only applies to the show that scheduled it.

## Command completion (CIQ-372)

Both renderers get completion titles from the search result for the current
query revision. A late search cannot install or clear a different edit's
suggestion, even after typing A → B → A. In GPUI the dim suffix is painted
separately from the editable line, at its end and within the same scroll mask.
It is not selected, copied, or given to the input method. Plain Tab accepts
it only at the end of a focused field without a selection or IME composition.
The accepted suffix preserves the typed prefix and produces one query edit.
A committed leading `@` or legacy `>` replaces the search glyph with `@`.
The input paints the command body once, but keeps the original marker in its
query and selection offsets. Deleting the leading marker restores search chrome.
Tab without a native hint keeps its normal behavior; WebView's Chat/Media
cycle is not part of this migration slice.

## Search results grid (CIQ-371)

The native panel uses the same Grid view setting as the WebView. Apps,
Quick Launch, and Show All Apps render as tiles; headings, files, and actions
span the results width. There is one virtual-list item per visual row, so
drawing a dense grid does not create widgets for every result. The tile
geometry follows the reference CSS: 104 logical px minimum column width,
96 px tile height, 36 px icons, and centered titles wrapping to two lines
with an ellipsis on overflow. Full-width detail rows are flat until selection
or hover; their paths are available on hover rather than as a second line.
Switching layouts or DPI keeps the selected host result index.

Nex bundles static DM Sans Regular, Medium, SemiBold and Bold faces under
the SIL Open Font License. GPUI registers the faces in memory before the
first window and keeps Windows glyph fallback for other scripts. DirectWrite
in this GPUI version uses grayscale text; desktop ClearType tuning does
not switch these glyphs to an RGB mask. The launcher uses 22/28 DIP query text,
14/20 DIP result titles, 12/16 DIP list subtitles and 13/16 DIP tile labels
(font size / line box). Full-width titles ellipsize; only app tiles wrap to
two lines.

The compact and expanded headers share the same control center; the
expanded separator is outside the control row. Both renderers limit
launcher height to the Windows work area below the search anchor, reserving
a 20 DIP bottom gutter for tall result grids. The cap reduces the scroll
viewport, not the tile size, and does not change shorter panels that already
fit. The native GPUI launcher has no user resize handles; programmatic
expansion remains.

Launcher results reserve a fixed icon slot while a cold app icon is
loading. Files, folders, web results, Show All Apps, and command rows have
dedicated artwork rather than initials or a generic square. At 100%,
GPUI builds the 24 px image for list apps and search-bar pins lazily on its
asset executor, filtering premultiplied color and alpha before sampling the
GPU atlas. A pin and result with the same source reuse the filtered raster.
This keeps thin strokes from falling between bilinear samples and avoids
edge halos without changing slot size or pin hit targets.

For app grid tiles (CIQ-384), GPUI filters cached PNGs for the 36 DIP slot
at its current monitor scale: 36, 45 or 54 physical pixels at 100%, 125% or
150%. It preserves native detail when the source is already smaller. Artwork
is contained in a square, and the image itself receives the WebView's 8 DIP
corner radius. Changing DPI replaces the tile variant; evicting the source
releases it. List rows, compact pins, shell extraction, the persistent cache
and the WebView fallback keep their existing behavior.

Unmodified arrow keys move between tiles: Left/Right continue onto the
adjacent row; Up/Down keep the column where possible and skip headings.
Shift+Left/Right still select text, and a live IME composition keeps its
arrow keys. Grid view is only for launcher results; clipboard history
temporarily uses its own layout without changing the search preference.

Compare the same query, theme, and Windows display scale in WebView and
GPUI, with an opaque panel for captures. This change does not port glass
appearance or the WebView search-result preview. Clipboard history uses its own tiles.

## Search results list (CIQ-375)

When Grid view is off, GPUI uses flat 44 px result rows with the WebView
list's 24 px icons, secondary text, and selection and hover overlays. Web
results don't repeat their URL as a subtitle. Section labels and status
lines are separate, shorter virtual rows, and the main search tabs use the
same visual treatment in list and grid modes. Toggling between the two
keeps the selected host index; arrow keys still move up and down the list
and left and right within the search text. The dedicated clipboard
presentation uses its own four-column bento grid. The preview sidebar remains
WebView-only.

## Launcher search bar and footer (CIQ-374)

Compact idle and expanded results use the same borderless search field,
20 px search glyph, and 21 px query text. If Compact view is enabled, pinned
apps stay in the header when a query expands the panel. The overflow arrows
move by up to three pins, keep whole icons in view, and do not select an app.
In compact idle, Up/Down still select a pin and Enter launches it. In the
expanded panel those keys continue to act on results.

The expanded footer uses the Nex brand mark and the same Settings, GitHub,
and website actions as WebView. The Settings button opens the existing
settings window. Compact idle has no footer; clipboard history keeps its
own layout. GPUI does not advertise Tab to chat until it supports the
shortcut. The desktop top bar, glass, and result preview are separate.

## Result pin controls (CIQ-376)

The list and app tiles show a filled bookmark for a pinned result. Hover
an eligible app, website, or Quick Launch item to reveal its pin button.
Pinning changes Quick Launch without selecting or opening the row. The
worker checks the query, row revision, and canonical indexed path or URL
before applying the change, so a replaced row cannot redirect a click.
Clipboard items, files, and non-web actions do not get this button.

## Query diagnostics (CIQ-381)

GPUI host-sync diagnostics log row and icon counts, not typed or pasted
queries. Editing the input does not emit a per-query log record. Existing
entries from older builds are unchanged.

## Activating results while typing (CIQ-382)

Search keeps the previous list visible while the next query is pending or the
index is busy. In GPUI those old rows are read-only: pressing Enter, clicking
a row or clicking its pin cannot act on them. The input generation travels
with the search request and reply; a row refresh keeps the generation that
produced it. The worker checks that generation and the painted list revision
before resolving a target. Returning to an earlier query waits for its fresh
reply, while edits to surrounding whitespace reuse the same search.

For local verification, use two harmless indexed apps. In both list and grid
mode, switch the query before its results settle and try Enter or a click:
neither should launch the old app. Once settled, both should open the new
app. Also check idle Quick Launch and opening/copying a harmless clipboard
entry from `@clip`; no extra reopen or keypress should be needed.

## Opaque launcher palette (CIQ-380)

The GPUI launcher follows the Appearance setting: Dark (`black` in config)
uses the dark palette, and Light (`white`) uses the light palette, regardless
of the Windows app theme. Changes apply from the shared host settings without restarting,
including the search field, selection, result rows, pins, and footer.
Liquid glass and acrylic rendering are unchanged.

## Result selection and shortcuts (CIQ-379)

Moving the pointer over an actionable GPUI result highlights it; Enter
then opens the highlighted result. After a streamed replacement, a
stationary pointer can reselect the newly painted row directly beneath it.
Keyboard navigation takes precedence until the pointer moves again.
This only changes the highlight, and neither hovering nor a replacement
launches anything. Selection is validated against the same query and
row revisions that protect activation.

Ctrl+J and Ctrl+K move down and up; Ctrl+Home and Ctrl+End select and
reveal the first and last actionable result in the active tab. Headings
and status lines never become selected. The shortcuts leave a live IME
composition alone, and plain Home/End and list Left/Right still act on
the search text.

## Launcher states (CIQ-378)

Both renderers distinguish a quiet bare launcher (including a pending idle
feed with no content), results hidden by the selected category, and a
real status message. A host notice with no results is visible rather than
hidden behind the bare header. An explicit status row takes precedence
over the host notice, including when the previous notice is cleared separately. A filtered list says “Nothing in this tab”
without replacing the underlying results.

The native tabs and scroll position reset on a fresh show, not a refocus.
During a deferred Quick Launch reveal, the WebView host can finish waiting
on an empty-but-ready snapshot instead of waiting for the reveal timeout.
The host still owns show timing and sizing during the migration.

## Seeing the GPUI window

The panel sets `WDA_EXCLUDEFROMCAPTURE`, so screenshots return whatever is
behind it - the same reason the glass cannot be captured. For UI work on the
GPUI window only, run with `NEX_GPUI_SPIKE_CAPTURE=1`, which skips that call.
Then capture just the window rect (`GetWindowRect` on the `Zed::Window` class)
with `CopyFromScreen` and read the PNG back. This is how the zero-height
`uniform_list` bug was found: the screenshot showed the search field and no
rows, and the pixel count confirmed no text below it.

## Known gaps

- IME candidate positioning: `update_ime_position` is a no-op on Windows in
  gpui 0.2.2. Composition text itself is handled (`WM_IME_COMPOSITION`), so this
  needs a patch or a vendored GPUI for the caret-following candidate window.
- Accessibility, text selection across views and rich content came free from
  the web engine and must be rebuilt.
- The search field is a custom element (`ElementInputHandler`); GPUI has no
  text-input widget of its own.
- Glass appearance with GPUI over the presenter is unverified and needs a human.

## Build notes

- The GPUI dependency tree needs `opt-level = 2` on this 7.9 GB machine;
  opt-level 3 OOMs rustc on the `windows` crate
  (`CARGO_PROFILE_RELEASE_OPT_LEVEL=2`).
- CI checks the feature with `cargo check -p nex --no-default-features --features gpui-panel`.

## Cutover

When every view is ported and the parity gates pass, the webview stack
(`wry`, `tao`, WebView2), the embedded HTML assets and the `nexasset` protocol
are removed, and ADR-0001 is superseded by a new ADR.

## Search result highlight and scroll affordance (CIQ-356)

In the GPUI launcher, pointer motion and keyboard navigation update the
same validated result selection. The selected fill and outline are the only
search-row highlight. A pointer parked over the previous tile does not
leave a second highlight or override the selection fill. Bento and the
separate bookmark/pin controls retain their own interaction styling.

The result viewport keeps the WebView's 6 DIP padding **between** a row
and the scrollbar. The 10 DIP `scrollbar-width: thin` gutter is at the
outer edge, with a rounded 6 DIP thumb and a transparent track. Grid
always reserves this gutter; a list without overflow gets the width back.
The virtual list still receives the wheel everywhere, including over the
rail, without measuring offscreen items. Only a real pointer move or a
changed scroll position reveals the thumb. The color eases in over 300 ms
and fades out over 300 ms after 1.4 s idle; Windows reduced motion skips
both transitions. Dragging or paging does not activate a result or move
the text caret. Short lists, status and compact views have no thumb.

## Typed launcher state (CIQ-359)

The native launcher reads the same Rust `ShimState` that the fallback uses
to build its WebView JSON. GPUI observes mutable access to that state under
the existing mutex. Multiple writes before a frame require one read of the
latest state, not a replay of intermediate results. An unchanged frame does
not lock the host to copy the query, derive rows, reconcile the input, or
compare pins. A visibility transition always refreshes the snapshot, even
when a hide and reopen happened between frames. User actions still carry
their query/row/show identity back to the host for validation.

This changes the launcher state sync, not the timer policy. Media clocks,
async artwork, compare-window geometry and hidden housekeeping keep their
own cadence. WebView state serialization and indexer IPC are unchanged.
Chat remains separate from Settings migration.

### Warm launcher reveal with a running-app dock

Dock window enumeration runs on its own single-flight worker. An accepted launcher hotkey no longer waits for a concurrent running-window scan on the input worker. A hidden/re-enabled dock discards unfinished inventory from the prior mode. This does not change the hotkey duplicate-detection window, focus policy, or show animation.

Windows check: enable the dock, open several harmless application windows, and repeatedly open the launcher by hotkey and dismiss with Escape at an even cadence. Type immediately after several openings. Repeat with the dock off. The launcher should not intermittently pause for the dock inventory; dock entries should still appear, update, and target the right window after hiding and restoring the dock. For outliers, compare the new `hotkey_event received input_queue_ms=…` (accepted UI-process input until worker dispatch), `show_latency worker_ms=…` and `native launcher shown … elapsed=…` log lines. These measure different stages; none measures physical key-down to DWM first paint. The Windows shell and first visible frame must still be checked interactively.

### Launcher responsiveness baseline

Separate search work from what someone sees on screen. On a disposable
Windows desktop with a stable index, use the same build, monitor, theme,
and known search query. Record the DPI and whether the Dock is enabled.

- **First show:** restart Nex (without clearing a real index or profile),
  press the launcher hotkey, then type immediately. Record the first show
  separately for each restart. Check that the first character is retained.
- **Repeat shows:** after the first show, collect at least 20 hotkey opens
  followed by the same first character. Dismiss with Escape between runs.
  Repeat at 100% and 150%, with the Dock on and off, and keep each group
  separate rather than averaging unlike setups.
- **Measure what is visible:** from a local high-frame-rate recording that
  includes a visible physical key press on the same timeline, measure
  hotkey press to first visible launcher frame and first character press to
  first results for that query. If a reliable key timestamp is unavailable,
  report the check as qualitative, not a latency reading. Use a test
  profile and non-sensitive query. Record the capture frame rate, sample
  count, median, and p95 (or individual times for a small first-show set).
- **Explain outliers:** compare the stage logs above, but don't add their
  durations or treat them as visible-frame timings. A missing first key
  or stale result is a failure, not a sample to quietly drop.

For the backend-only comparison:

```powershell
cargo test --locked -p nex --test perf_query_latency_test -- --exact warm_query_p95_under_15ms --nocapture
```

The test reports the first in-memory search after fixture setup, each warm
batch's p95, and the median of those warm p95s. Only the existing 15 ms warm
budget is enforced. It does not measure database cold start, keyboard
dispatch, or GPUI rendering, and a green gate does not replace the live
check.

For a controlled live run, set `NEX_TRACE_SEARCH_LATENCY=1` before launching
Nex. Accepted search-worker replies log one `search_published` record with
stage timings in microseconds. `queue_us` is dispatch-to-worker wait;
`worker_us` includes cache wait (also reported separately); `publish_us`
covers delivery back to the runtime and accepting the reply into its result
model. `total_us` spans those three stages. Discarded and failed replies,
inline-only results, and pre-dispatch input aren't included. This trace
does not timestamp the visible frame. The trace contains timing and numeric
generation only, not query text, paths, or result names. Leave the flag
unset for normal use and for visual latency measurements.

### Directional launcher morph and repeat-open material handoff

Dock All apps grows from a small bottom-centered rounded sheet and AppBar
Search grows from a small top-centered sheet. The client viewport keeps its
settled layout and swap chain dimensions; the local sheet grows and the
owner travels vertically, with the native input contour following it.
Glass refracts the measured sheet, not a scaled screenshot. Text is never
scaled; it fades into the normal layout as the sheet opens. Key input,
content-height changes and reduced motion retain the existing instant path.

Each authoritative open retires the previous optical show, including when
a hide/reopen was coalesced. First receipt qualification uses a fresh capture
frame and the exact current plan; retained texture re-clips never run before
the first accepted frame. Short transient placement failures can retry
within 300 ms; consent, capture exclusions and safe Acrylic fallback
remain unchanged. Check rapid AppBar open/hide/reopen in Glass and compare
each successful open with the live material log. Test the directional shapes
at 100%, 125%, and 150% and confirm the hotkey does not animate. Dismiss with
Escape or outside click (including native foreground departure when the
mouse hook does not emit), verify the sheet contracts toward its own source,
and immediately click another app or reopen during the contraction. Test
clicking desktop wallpaper as well as a normal app; a pending foreground
handoff must not skip the disabled exit. The reverse must not keep focus,
delay app launch/sync hide, replay old results,
or alter a later unrelated hotkey entry. Test toggling Windows reduced
motion and capture consent during the exit: stop capture and hard-hide.

### Native Power motion

Pointer-opened Power choices use a 110 ms opacity transition without moving
the controls or their hit targets. Keyboard open, confirmation and back
navigation draw at full opacity. Nex reads Windows Animation effects when
opening the menu, without requiring a restart after a settings change.
Do not activate a system power action to verify the transition: open Restart
confirmation, verify Cancel is selected, then press Escape.
