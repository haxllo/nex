# GPUI-only source cutover draft

This change removes the embedded legacy desktop HTML, CSS and JavaScript,
their private protocol handler, Wry/WebView2 dependencies, and JavaScript tests
that directly execute those pages. It does not remove unrelated tooling, native
artwork, the shared Windows host, or existing user data. Native fallback artwork
still has a byte-level check, and native runtime and packaging tests stay enabled.

The legacy updater history preservation is tracked separately in #702 and #703.
No Chat port or exporter is part of this change. No tag or public updater
workflow is changed here. Do not use this draft ref for a public release:
the previous workflow requests the now-retired legacy build and fails closed.
The maintained release ref remains responsible for legacy release builds until
the release cutover is explicitly approved.

The unreachable WebView presenters for AppBar and indexing progress, along
with the AppBar's old presentation state, are also removed. The native AppBar
reservation, popup and input paths, and the indexer's progress command and
finish timer are unchanged. Windows CI rejects reintroduction of those files.

The shared launcher no longer builds or sends messages to a WebView Settings
window. GPUI still owns Settings activation, hotkey recording and save
feedback; the existing config save and Dock acknowledgement paths are intact.

The launcher no longer has a WebView constructor, DOM input or message
handlers, browser-process diagnostics, or a controller rebuild path. The
shared host temporarily retains an uninhabited page type and unreachable
presentation plumbing to keep the native shell behavior unchanged.

Media refresh and Dock snapshots now reach GPUI without encoding payloads
for the old page. App action validation and native Dock identity checks remain.

The old page can no longer acknowledge readiness, paint or geometry. The
launcher keeps its native show acknowledgement, and the Dock still validates
its native frame before reveal. The old page resize timer is gone.

Remaining work before closing #538: remove that shared-host plumbing and
audit native tests for behavior previously covered
by the retired page tests. An automated build is not a live Windows check of
focus, work-area recovery, monitor scaling, or material rendering.

## Regression coverage at the source cutover

The [Windows run for `f3ce6728`](https://github.com/haxllo/nex/actions/runs/49782956960)
ran the native suites below. They cover behavior, not pixel parity with the old
page. WebView-only DOM, postMessage and prototype Chat assertions have no native
equivalent and are intentionally retired.

| Behavior | Native checks that ran |
| --- | --- |
| Launcher focus and stale search | `opening_activates_then_focuses_and_never_focuses_a_denied_or_hidden_window`; `gpui_focus_retry_cannot_cross_hide_and_reopen`; `gpui_retyped_query_waits_for_new_reply_but_whitespace_reuses_warm_rows` |
| Launcher sizing and DPI | `gpui_input_mask_follows_resize_and_rolls_back_on_frame_failure`; `full_hd_at_150_percent_reserves_a_dpi_scaled_gap_below_the_footer` |
| Dock reveal, action identity and taskbar recovery | `no_ack_for_unplaced_wrong_sized_or_unpublished_frame`; `stale_frames_timers_and_input_cannot_cross_a_dock_launcher_dock_roundtrip`; `takeover_requires_current_paint_hit_testing_and_a_fresh_recovery_control` |
| Media, Settings and AppBar | `stalled_pushes_hold_and_recovery_never_jumps_back`; `save_accepts_the_existing_settings_field_contract`; `settings_save_starts_and_stops_a_guarded_dock_in_the_same_process`; `fullscreen_or_disable_releases_then_reveal_reacquires_and_drop_releases` |

Before shipping, use one Windows build to verify physical first-keystroke input
after cold launch, 100/125/150% scaling, and Explorer restoration after shutting
off the Dock. Exercise forced renderer loss only on a disposable desktop. The
automated run does not prove these end-to-end behaviors.
