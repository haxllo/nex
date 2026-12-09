# The launcher surface: states, invariants and the target flow

One HWND, one WebView, many views. This document is the audit of the whole
workflow after the dock became a second resting mode of the launcher window, and
the design the next changes should follow.

Code anchors: `overlay/host.rs` (window, geometry, reveal), `overlay/shim.rs`
(logical state and what reaches the page), `runtime_loop.rs` (what the worker
does on each event), `assets/app.js` (what the page renders).

## 1. Surfaces and views

The launcher HWND is in exactly one **surface** at a time.

| Surface | Window | Page |
|---|---|---|
| Hidden | invisible (cloaked or SW_HIDE) | last view, or gone after warm release |
| Dock | bottom centred, compact height, measured width | `#dock` |
| Launcher | launcher placement, 760 wide, content height | `#panel` |

Inside the Launcher surface the page has exactly one **view**:

- idle - compact search row with pins, or the expanded idle feed
- search results
- all apps - the app grid, searchable
- chat
- What's New
- clipboard bento
- power view - the power panel on its own, opened by the bar's power entry
  (CIQ-352)
- transient sub-states: power panel, context menu, confirmation card, chat
  picker

`Settings` and the chat file picker are separate windows and are not views of
this surface.

## 2. Events

- hotkey press (show / toggle / hide)
- `Escape`, outside click
- query input, submit, row selection
- dock apps entry, Nex menu "All apps" row (bar and tray), dock resize, dock
  activate / minimise / close
- dock auto-hide pointer movement
- bar shown / hidden / failed / hung
- taskbar gate on / off, game mode on / off
- fullscreen app entered / left
- panel background / theme / DPI / monitor changes
- WebView ready, rebuilt, or lost
- page painted acknowledgement
- page measurement (height, or dock width + height)
- glass presented, glass failed, glass show timeout
- warm-release timer
- settings opened / closed, lock / sleep / power

## 3. Invariants

1. **One surface.** The launcher HWND is never half dock and half launcher.
2. **View before reveal.** The page has the target view applied before the
   window is uncloaked.
3. **Geometry before reveal.** Width, height, position, region and glass size
   are settled together before the first visible frame.
4. **Deterministic size.** The same view content produces the same size. A
   repeated state must not resize.
5. **No overwrite.** An asynchronous load (idle content, quick launch, icons)
   never replaces an active view.
6. **The gate follows availability, not visibility.** A bar hidden for a
   fullscreen app is still available; the taskbar stays gated.
7. **Auto-hide is dock-only and pointer-driven**, with hysteresis, and is
   suspended while the launcher is open.
8. **Show restores the surface's geometry.** Launcher: 760 wide, launcher
   position, full-height viewport. Dock: bottom centred, measured width,
   compact height.
9. **Every hide names its return surface.** Dock when armed, Hidden otherwise.
10. **Readiness.** Nothing is posted before the page is ready; on
    `WebviewReady` the current surface and last content are re-posted.
11. **No teardown under a visible surface.**
12. **One owner per view flag.** A view is entered and left by one atomic state
    push, never assembled from setters that undo each other.

## 4. What the audit found

Fixed in the dock work:

- The dock window was DWM-cloaked: visible to Win32, never composed.
- The dock glass never ran the reveal handshake.
- Show from the dock did not restore the launcher's width or height.
- A warm-release teardown could destroy the WebView under the dock.
- Dock messages sent before the page was ready were lost.
- Auto-hide applied while the launcher was open, and without a dwell, so the
  dock flag flapped.
- The desktop (`Progman` / `WorkerW`) counted as a fullscreen app.
- Explorer shell windows were listed as dock apps.
- The idle path could overwrite the all-apps view; `show_idle_or_quick_launch`
  is now guarded by the apps flag, and `prime_idle_content` /
  `prepare_idle_content` refuse to run in that view.
- `set_results` clears the apps flag by design, so the apps view is pushed by
  `set_all_apps_view` and filled by `append_all_apps`, not by smaller setters.

Still open:

- **Duplicate pushes.** One transition produces many `[nex][state]` lines (the
  same state six to eight times). Every setter posts `Apply`, and nothing
  coalesces them. The page re-renders and re-measures each time.
- **Cold first show.** Quick Launch is seeded in the worker but only reaches the
  overlay state on the first show's load. The seed is now pushed at startup, so
  the first reveal has pins; this needs verification.
- **Compact vs expanded.** The all-apps view forces expanded. Returning to the
  launcher restores the configured compact bar, which reads as "empty" after a
  full grid. This is a product decision, not a bug: either keep the last visual
  density or always return to the configured mode.
- **App-view search.** Typing in the all-apps view leaves it for a normal
  search. If the view is meant to be searchable in place, it needs its own
  filter path.
- **Multi-monitor.** One dock, one launcher, primary monitor.
- **Elevated windows.** The dock cannot open or close them from Medium IL.

## 5. Target flow

State is owned by the host. The runtime sends intents, not raw show/hide.

```
Intent: ShowLauncher | ShowAllApps | Hide | DockArmed(bool) | DockAutoHide(bool)
```

The host keeps one record:

```
SurfaceState {
  surface: Hidden | Dock | Launcher,
  view: Idle | Search | AllApps | Chat | WhatsNew | Bento,
  generation: u64,
  dock_armed: bool,
  dock_auto_hide: bool,
  dock_revealed: bool,
  geometry: Rect,
}
```

A single `enter(next)` function performs a transition:

1. Bump `generation`.
2. Decide geometry for the next surface and view.
3. Apply the page view and content in **one** message.
4. Resize, reposition, sync region and glass with that geometry.
5. Reveal only when a paint ack for this generation arrives.
6. Discard any resize or ack from an older generation.

Transition table:

| From | Intent / condition | To | Notes |
|---|---|---|---|
| Hidden | hotkey | Launcher(Idle) | restore 760 width and last launcher height |
| Hidden | dock armed | Dock | measured width, compact height, bottom |
| Dock | hotkey | Launcher(Idle) | cloaked through the switch |
| Dock | apps entry | Launcher(AllApps) | same switch, grid content in the first push |
| Any | Nex menu "All apps" | Launcher(AllApps) | the same `ShowAllApps` event as the dock entry |
| Any | bar power entry | Launcher(Power) | `ShowPowerView`; rows and query cleared, the all-apps flag released |
| Launcher(Power) | Escape / Back / Lock / Sleep | Dock if armed, else Hidden | the page posts `escape`; the host's hide clears the view |
| Launcher(Power) | confirmed Shut down / Restart, Sign out | Hidden | the host hides before it runs the action |
| Dock | pointer leaves keep zone | Hidden (dock auto-hide) | 600 ms dwell |
| Dock | bar gone / gate off | Hidden | |
| Launcher | Escape / outside click | Dock if armed, else Hidden | dock returns only after the launcher is hidden |
| Launcher | submit / launch | Dock if armed, else Hidden | the launched app owns foreground |
| Launcher | settings | Hidden + Settings window | |
| Launcher(AllApps) | query typed | Launcher(Search) or AllApps(filtered) | one decided rule, not both |
| Launcher(AllApps) | query cleared | Launcher(AllApps) | full grid |
| Launcher(any) | fullscreen app | Launcher stays; dock not shown | the bar hands its edge over |
| Any | WebView rebuild | same surface | re-post view and content on ready |

### The power view

`ShimState.power_view` is a request number, 0 when the launcher is not on the
view. `show_power_view` hands out a new number each time, so a second press of
the bar's entry reaches the page as a new request; every hide sets it back to 0.
The page opens its existing power panel when the number changes and *pins* it:
the closes a later push, an empty row list or the compact bar would make are
ignored, because the panel is the whole view. Escape, Back and a completed Lock
or Sleep post `escape`, which takes the normal dismiss path back to the dock.
The destructive rows keep the panel's own confirmation; the power actions are
the same `powerAction` messages the launcher's power button sends.

## 6. Protocol

One message shape for the page, rather than a growing set of unrelated keys:

```
{ "surface": { "mode": "dock" | "launcher", "view": "idle" | "apps" | ...,
                "glass": true, "generation": 12 },
  ...content (rows, dockGroups, quickLaunch, ...) }
```

Page to host:

```
{ "t": "surfacePainted", "v": { "generation": 12 } }
{ "t": "surfaceResize",  "v": { "w": 420, "h": 60 } }
{ "t": "dockActivate" | "dockMinimize" | "dockClose", "v": hwnd }
```

The host ignores anything whose generation is not current. That single rule
removes the class of bug where a late dock resize lands on an open launcher.

## 7. Order of work

1. Coalesce `Apply`: one push per event-loop turn, not one per setter.
2. Add the generation counter and use it for resize and paint acks.
3. Move the surface/view decision into one host function; port dock and
   launcher entry to it.
4. Decide the two product rules: compact vs expanded return, and in-place
   filtering of the all-apps view.
5. Remove the temporary `[nex][state]` trace once the transitions are quiet.
6. Tests: a pure transition table (Hidden/Dock/Launcher x intents), plus page
   view selection for the message shapes above.
