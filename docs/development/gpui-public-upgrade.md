# Public GPUI release: check the legacy updater

The migration branch's unsigned GPUI package is separate from the public tag
workflow. Do not switch public packaging or update discovery until the upgrade
from the currently shipped WebView release preserves user data.

## Baseline diagnostic

The read-only [workflow for the diagnostic](../../.github/workflows/verify-legacy-updater-data.yml)
installs pinned v3.5.2 on a disposable GitHub-hosted Windows runner. It uses
the published updater to force a same-version reinstall with its normal
backup cleanup. It places a synthetic marker under the default Win32 WebView2
profile location and a control outside the install root. It does not use real
Chat storage, test the native installer, or publish anything. It must abort
if the legacy updater's plan points to a different release or target.

This distinguishes an installer overwrite that happens to leave the previous
files untouched from a self-update that moves the old install out of the way.
The old UI stores Chat conversations in WebView localStorage
(`nex.chat.history.v1`), independently of Nex settings and pins.

## Public cutover gate (not covered by the baseline)

- Use a fresh disposable Windows session with the actual shipped release.
  Create a synthetic Chat transcript in the legacy profile, pin two apps,
  and set a nondefault shortcut and theme. Record the actual profile path;
  include a profile override case where applicable.
- Exercise the built-in updater path against an unpublished, version-advanced
  GPUI installer. Keep the normal backup cleanup. Confirm the new UI launches,
  settings and pins survive, and the transcript is preserved locally in a
  usable form without needing to keep the legacy UI. If an exact live run
  cannot be staged, label file-move simulations as such and leave this gate open.
- Recheck a direct jump from the currently shipped release, including versions
  that can skip any bridge. Do not copy unrelated profile contents or use
  anyone's actual profile. Check that Nex exits cleanly and restores Explorer
  when Dock had replaced the taskbar.
- Confirm what happens if the installer or restart fails, and only then change
  the public packaging flags and release notes. Retiring the UI does not
  authorize deleting stored conversations.
