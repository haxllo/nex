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
