# Legacy Local Storage preservation candidate

The published v3.5.2 updater probe in #701 showed that backup cleanup removes
files in the installation's default WebView2 profile. Do not switch the public
update until the old Chat transcript can survive a direct upgrade.

This candidate identifies the matching backup for a per-user stable updater
transaction from its setup path and log. It archives only the default
profile's Local Storage database files under the current user's Local AppData
outside the install and updater cache. This is a raw database archive, not a
Chat export or restore UI. It does not copy the rest of the browser profile.
It rejects uncertain paths, reparse points, incomplete stores, elevated runs,
and attempts to overwrite an archive. Profile overrides and machine-wide
installs still need explicit handling or a fail-closed public update path.

No installer calls this helper yet. The Windows fixture verifies archive bytes
against synthetic files after deleting a fixture backup. Before public use,
connect and verify the real installer handoff, failure rollback and retry. On a
disposable Windows VM, seed a conversation using the shipped legacy Chat UI and
confirm it can be recovered through a direct update to an unpublished native
build. Do not delete the raw store until a usable export or restore is proved.

The recovery fixture separately seeds the legacy origin and Chat storage key
using real WebView2, archives its Local Storage database, deletes the moved
fixture installation, and opens the archive in a fresh WebView2 profile to
compare the exact transcript bytes. The file move and cleanup are a simulation:
the fixture does not launch GPUI, wire the installer, or install a release.
