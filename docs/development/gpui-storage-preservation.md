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

The public installer does not call this helper. The Windows fixture verifies archive bytes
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

An unpublished installer variant is compiled only in the migration PR check.
With the old updater's switch and matching work-directory/log/backup layout,
it archives before Setup modifies the installation and returns failure if the
archive does not succeed. The check deliberately presents an unrelated
transaction first to verify that no new binary is installed in that case. Then
it runs the fixture Setup against the matching transaction, compares the
installed GPUI executable with the package manifest, removes the old fixture
backup and recovers the transcript in WebView2.

The candidate's installer metadata is 3.5.3; it is not a public version bump.
The workflow does not run the released updater against this unpublished asset.
The old updater's directory move, log and deletion are still replayed. This
does not certify release selection, rollback/retry, profile overrides, full
GPUI interactive behavior or an end-user archive export.
