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

Remaining work: remove unreachable non-GPUI branches in the shared Rust host,
before closing #538, and audit native tests for any behavior still only covered
by the retired page tests.
