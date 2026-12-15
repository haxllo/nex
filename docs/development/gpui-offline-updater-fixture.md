# Offline fixture for the legacy-to-GPUI direct upgrade

The shipped v3.5.2 updater only accepts public release discovery and downloads.
A private candidate cannot test that unmodified entry point without
publishing. This fixture checks out the exact v3.5.2 tag commit and verifies
the original updater source blob. It patches that disposable checkout only
to use an unpublished release identity and two local files. The real manifest
and checksum preflight, process stop, backup move, installer launch, restart,
cleanup, and rollback remain unchanged in the pinned source. No fixture
binary is uploaded or distributed.

The first Windows check intentionally supplies a wrong installer checksum
and verifies failure before the process-stop or backup stages. It is not an
upgrade result. After the installer handoff check passes, use the same fixture
with its verified unpublished Setup and synthetic WebView2 transcript to
exercise success, cleanup, and rollback. Report the eventual run as the
v3.5.2 update transaction using local test assets, not the untouched shipped
binary downloading an actual public release.
