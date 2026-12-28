# Testing and quality gates

Nex has five gates. CI runs all of them on Windows; running the same five locally
before a pull request is what keeps a red build from being a surprise.

## The gates, in order

| Gate | Command |
|---|---|
| JavaScript assets | `pnpm exec vitest --run` |
| Release build | `cargo build --locked --release --bin NexUIProcess --bin NexHelper --bin NexIndexerProcess` |
| Rust tests | `cargo test --locked -p nex` |
| Query latency | `cargo test --locked -p nex --test perf_query_latency_test -- --exact warm_query_p95_under_15ms` |
| Runtime smoke | `cargo test --locked -p nex --test windows_runtime_smoke_test` |

CI also verifies the three binaries exist before running the test gates, and, on a
pull request, checks that a Linear (`CIQ-<n>`) or GitHub (`#<n>` or issue URL)
reference appears in the title or body if any file under `apps/`, `scripts/`, or
`manifests/` changed.

## Measuring the native desktop

Use a separate test profile with a solid background, disposable discovery roots
and automatic startup disabled. Quit the existing Nex instance first. Set
`NEX_TEST_SHOW` in the test process environment before running
`NexUIProcess.exe --foreground`. Leave it unset for ordinary launches.

- `1` or `true` opens the launcher once, as in the smoke test.
- `settings` opens native Settings through the same event the tray uses.
- `cycles` opens and dismisses the launcher 24 times. Keep the desktop
  idle for this test. A visibility mismatch or four-second timeout interrupts
  the run. Each show waits for the native presentation acknowledgement.

Compare the `[desktop-probe]` private bytes and working set (both in KiB)
and process handles every four cycles and after eight seconds of rest.
Compare warm groups across runs with the same index, display, Dock and power
settings. A single run includes initialization and cache growth. Inspect the
indexer, GPU and any video player separately. The probe sends runtime events
and cannot test the physical keyboard hook, pixel appearance or input latency.

## What each gate covers

**JavaScript assets.** Vitest runs the TypeScript tests under `tests/js/`, which
cover the parts of the page that can be exercised without a browser: chat history
and action rendering, provider configuration, the media clock, and What's New
rendering. These are unit tests over extracted logic, not a page test.

**Release build.** A release build is the gate, not a debug build. Two reasons:
the release profile is what ships, and several modules only compile under it.

**Rust tests.** `cargo test -p nex` covers unit tests inside the crate and the
integration tests under `apps/core/tests/`. That includes config parsing and
migration, the search contract, the index store, discovery, hotkey runtime, the
transport contract, settings, startup, and search reliability.

For a single module while iterating:

```bash
cargo test -p nex --lib chat
cargo test -p nex --lib config
```

**Query latency.** A performance gate rather than a correctness test: it builds a
realistic corpus, runs warm queries, and asserts the median batch p95 stays under
15 ms. It runs by exact name because running the whole perf file would include
benchmarks that are not gates.

**Runtime smoke.** Registers a hotkey and round-trips the transport. It is skipped
unless `NEX_WINDOWS_RUNTIME_SMOKE=1` is set, which CI sets and a local shell does
not.

## Cross-process tests

The process isolation test starts a real indexer, talks to it over its socket, and
verifies snapshot publishing, restart recovery, protocol version rejection, and
shutdown. It is opt-in:

```bash
NEX_RUN_PROCESS_ISOLATION_TEST=1 cargo test -p nex-indexer --test process_isolation_test
```

It lives in the indexer's package because it needs that binary.

## What cannot be tested normally

**The helper.** `NexHelper.exe` embeds a `requireAdministrator` manifest, so the
test harness exits with `The requested operation requires elevation`. There is no
way to run `cargo test -p nex-helper`. Verify helper behaviour by hand.

**The glass material.** The panel calls `SetWindowDisplayAffinity` with
`WDA_EXCLUDEFROMCAPTURE`, so every screenshot method returns the desktop behind the
window. There is also no synthetic input path: the hotkey hooks drop injected
events.

Two techniques replace screenshots here:

```bash
cargo test -p nex --lib refraction -- --ignored
```

The ignored tests read back the real effect graph on the GPU at panel size, which
is the only automated evidence about the material. For anything the probes do not
cover, mirror the maths in a separate harness, or ask a person to look at the
screen and say what they see. A phone photograph of the display is real evidence;
a screenshot is not.

**Page layout.** Layout and contrast claims should be measured, not read off the
stylesheet. Render the page outside the app, drive it with a browser automation
tool, and assert on `getBoundingClientRect` values. This works because the page is
ordinary HTML and CSS; only the native material behind it is out of reach.

## Test-writing notes

- Test services must own a throwaway index. A service built from `Config::default()`
  opens the developer's real index and makes the suite interfere with itself.
- Tantivy tests contend for a shared writer under load. A commit followed by a
  garbage collection can exceed a reader deadline in the full suite while passing
  alone. If a Tantivy test fails only in a full run, rerun it alone before
  assuming a real failure.
- Anything asserting a process-global fact should skip when that fact does not hold
  on the machine running the tests, rather than fail.

## Next

- [validation-checklist.md](validation-checklist.md) for the manual pass before a release
- [onboarding.md](onboarding.md) for build setup and common build failures
- [overlay-and-glass.md](overlay-and-glass.md) for why capture and synthetic input fail
- [releasing.md](releasing.md) for what happens after the gates pass

## Testing a foreground build without changing Windows login registration

A temporary `APPDATA` is **not** a separate Windows account. Both the Nex
Run value (including cleanup of the old SwiftFind value) and the Explorer
StartupApproved flag live under the signed-in user's HKCU, outside that
directory. A duplicate UI launch now checks the singleton before automatic
registration. A test binary that *wins* the singleton would otherwise
register its own path or disable the installed copy, depending on its config.

For a foreground test build from this revision or later, set the opt-out **in
that process only**. Build first, then run from PowerShell:

```powershell
cargo build --locked --release --no-default-features -p nex-ui --bin NexUIProcess --features nex/gpui-panel
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$exe = (Resolve-Path (Join-Path $target 'release\NexUIProcess.exe')).Path
$start = [System.Diagnostics.ProcessStartInfo]::new()
$start.FileName = $exe
$start.Arguments = '--foreground'
$start.UseShellExecute = $false
$start.EnvironmentVariables['NEX_SKIP_STARTUP_SYNC'] = '1'
$testProcess = [System.Diagnostics.Process]::Start($start)
```

- [ ] With Nex already running, the second process signals the existing UI
      and exits rather than opening a second launcher.
- [ ] To test the new UI itself, quit the installed UI normally first, then
      run the snippet. The test build opens and does **not** sync the startup
      entries, even when its config has `launch_at_startup = false`. Quit it
      normally; launching the installed copy later is unaffected by this
      child-process-only switch.
- [ ] Run `cargo test --locked -p nex --lib startup_registration`. The fake
      writer verifies no change for a losing/failed claim or an opted-out
      owner, and one sync for a normal owner. No registry writes are needed
      to verify these paths.

This switch only skips the **automatic** startup sync. Do not use
`--sync-startup` or `--set-launch-at-startup` for this test: they still
explicitly change registration. This is not a second runtime or a general
sandbox: logging, config/index paths, indexer startup, the session singleton,
clipboard, hotkeys and shell UI still follow the normal runtime/config.
For full isolation, use a disposable Windows VM/account rather than only
changing `APPDATA`. Older builds do not recognise the opt-out.
