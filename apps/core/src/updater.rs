use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};

const RELEASES_API: &str = "https://api.github.com/repos/haxllo/nex/releases?per_page=40";
const RELEASES_USER_AGENT: &str = "Nex-Updater";

/// How often a running Nex asks GitHub whether a release exists.
///
/// The check used to happen once, at startup, so a session that lives for days -
/// which is how a background hotkey app is actually used - never learned about a
/// release until the process was restarted. Every comparable app rechecks while it
/// runs: Chrome and Brave settle on 5 hours, Firefox on 7. Five is the low end of
/// that and costs about 5 requests a day, against GitHub's 60 per hour per address
/// for an unauthenticated client. Checking on every panel open was the other
/// option and is not affordable: twenty opens in an hour is twenty requests.
pub const UPDATE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5 * 60 * 60);

/// Longest random delay added to a scheduled check: a third of a percent is too
/// tight to spread instances, so the spread is a fixed fraction of the interval.
///
/// It used to be a flat ten minutes against a 5 hour cycle, which is the right
/// size for production and wrong everywhere else: a shortened interval for a
/// diagnostic run did not shorten the jitter with it, so `NEX_UPDATE_CHECK_SECS=8`
/// slept 8 s plus up to ten minutes and the repeat could not be observed at all.
/// A fraction of the interval keeps the production spread (about 9 minutes at 5
/// hours) and scales with whatever the interval actually is.
const UPDATE_CHECK_JITTER_DIVISOR: u64 = 33;

/// Resolved interval between checks.
///
/// `NEX_UPDATE_CHECK_SECS` shortens it, so the repeat and the "only on change"
/// rule can be watched in a minute instead of five hours. Five hours of waiting is
/// not something a person verifying this will do twice.
pub fn check_interval() -> std::time::Duration {
    std::env::var("NEX_UPDATE_CHECK_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(UPDATE_CHECK_INTERVAL)
}

/// Spread for the next check, derived from the process so instances on the same
/// machine do not share a phase.
pub fn check_jitter_ms(seed: u64, interval: std::time::Duration) -> u64 {
    let span_ms = interval.as_millis() as u64 / UPDATE_CHECK_JITTER_DIVISOR;
    if span_ms == 0 {
        return 0;
    }
    // A cheap mix: the exact distribution does not matter, only that it is stable
    // per process and not the same for every one.
    let mixed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33;
    mixed % span_ms
}

/// Shortest gap between two checks caused by opening the panel.
///
/// The scheduled check runs every 5 hours, so a release published just after one
/// waited nearly the whole cycle before the Update button appeared - which is the
/// complaint: the button should be there without restarting Nex. Opening the panel
/// is the moment the button would be seen, so it is the moment worth asking at.
///
/// Thirty minutes bounds it at two extra requests an hour if someone opens the
/// panel constantly, against the 60 an hour GitHub allows unauthenticated.
pub const PANEL_OPEN_CHECK_MIN_GAP_MS: u64 = 30 * 60 * 1000;

/// When the last check finished. Shared so opening the panel can tell whether one
/// is due, rather than guessing from the schedule.
static LAST_CHECK_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Is a check already running? Opening the panel twice in a second must not make
/// two identical requests.
static CHECK_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// What the panel was last told, so the scheduled check and the open-time check
/// cannot disagree or push the same answer twice.
static LAST_PUSHED: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);

pub fn note_check_finished(now: std::time::Instant) {
    if let Ok(mut slot) = LAST_CHECK_AT.lock() {
        *slot = Some(now);
    }
}

pub fn last_check_at() -> Option<std::time::Instant> {
    LAST_CHECK_AT.lock().ok().and_then(|slot| *slot)
}

/// Claim the right to run a check, or say one is already running.
pub fn begin_check() -> bool {
    CHECK_IN_FLIGHT
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_ok()
}

pub fn end_check() {
    CHECK_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
}

pub fn last_pushed() -> Option<bool> {
    match LAST_PUSHED.load(std::sync::atomic::Ordering::SeqCst) {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

pub fn note_pushed(available: bool) {
    LAST_PUSHED.store(
        if available { 1 } else { 0 },
        std::sync::atomic::Ordering::SeqCst,
    );
}

/// The gap actually in force.
///
/// `NEX_PANEL_CHECK_SECS` shortens it, so the "checks when due" and "does not
/// check twice" halves can both be watched in a minute instead of half an hour.
pub fn panel_open_check_gap() -> std::time::Duration {
    std::env::var("NEX_PANEL_CHECK_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(std::time::Duration::from_millis(PANEL_OPEN_CHECK_MIN_GAP_MS))
}

/// Should opening the panel cause a check?
///
/// Never checked yet counts as due: the startup check may still be in flight, and
/// `begin_check` is what stops that from becoming a duplicate.
pub fn panel_open_check_due(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
    gap: std::time::Duration,
) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= gap,
    }
}

/// Should this result be pushed to the panel?
///
/// The first answer of a session always is - it seeds the state. After that only a
/// change is: a 5 hour cycle that repeats "still up to date" twenty times a day is
/// state churn for the page and one log line each time, and the user learns
/// nothing from it.
pub fn should_push(previous: Option<bool>, current: bool) -> bool {
    previous != Some(current)
}

/// What an update check can answer.
///
/// A failed check is its own answer. The previous shape returned
/// `(false, None)` for "up to date", for "no update script", and for "GitHub
/// was unreachable" alike, so a permanently broken updater looked exactly like
/// a current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate { latest: String },
    Available { version: String },
    Failed { reason: String },
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct ReleaseTag {
    #[serde(default)]
    pub(crate) tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    pub(crate) assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct ReleaseAsset {
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) browser_download_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    Stable,
    Beta,
}

impl UpdateChannel {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}

/// What can go wrong starting an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateLaunchError {
    UnsupportedPlatform,
    EnvironmentUnavailable(String),
    LaunchFailed(String),
}

impl Display for UpdateLaunchError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform => write!(formatter, "updates are only available on Windows"),
            Self::EnvironmentUnavailable(message) => write!(formatter, "{message}"),
            Self::LaunchFailed(message) => write!(formatter, "{message}"),
        }
    }
}

impl std::error::Error for UpdateLaunchError {}

/// Start an update in a process that can outlive this one.
///
/// The engine stops the running UI and moves the install tree out from under
/// it, so it cannot run inside the UI: `NexUIProcess.exe` cannot replace the
/// install it is executing from. The running binary is copied into the update
/// cache as `NexUpdater.exe` and started detached with `--update`.
///
/// That name is deliberate. It is not one of `RUNTIME_IMAGES`, so no stop path
/// in the engine can target the updater itself, whichever process started it.
pub fn launch_native_updater() -> Result<PathBuf, UpdateLaunchError> {
    let current = std::env::current_exe().map_err(|error| {
        UpdateLaunchError::EnvironmentUnavailable(format!(
            "could not resolve current executable path: {error}"
        ))
    })?;
    let updater = stage_updater_copy(&current)?;
    spawn_updater_detached(&updater)?;
    Ok(updater)
}

/// Copy the running binary somewhere it can run while its install is replaced.
fn stage_updater_copy(current: &Path) -> Result<PathBuf, UpdateLaunchError> {
    let directory = crate::updater_apply::update_cache_root()
        .join(format!("updater-{}", crate::updater_apply::timestamp_stamp()));
    std::fs::create_dir_all(&directory).map_err(|error| {
        UpdateLaunchError::EnvironmentUnavailable(format!(
            "could not create '{}': {error}",
            directory.display()
        ))
    })?;
    let updater = directory.join("NexUpdater.exe");
    std::fs::copy(current, &updater).map_err(|error| {
        UpdateLaunchError::LaunchFailed(format!(
            "could not copy the updater to '{}': {error}",
            updater.display()
        ))
    })?;
    Ok(updater)
}

#[cfg(target_os = "windows")]
fn spawn_updater_detached(updater: &Path) -> Result<(), UpdateLaunchError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, DETACHED_PROCESS, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let command_line = format!("\"{}\" --update", updater.display());
    let mut command_line: Vec<u16> = std::ffi::OsStr::new(&command_line)
        .encode_wide()
        .chain([0])
        .collect();
    let working_dir: Vec<u16> = std::env::temp_dir()
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // Handles are deliberately not inherited. `Command::spawn` passes
    // `bInheritHandles=TRUE`, so a child holds every inheritable handle this
    // process owns; any of those pointing into the install tree makes the
    // engine's own backup move fail with "in use" by itself.
    let launched = unsafe {
        CreateProcessW(
            std::ptr::null(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW | DETACHED_PROCESS,
            std::ptr::null(),
            working_dir.as_ptr(),
            &raw mut startup,
            &raw mut process_info,
        )
    };
    if launched == 0 {
        let code = unsafe { GetLastError() };
        return Err(UpdateLaunchError::LaunchFailed(format!(
            "failed to start the updater '{}': CreateProcessW failed with code {code}",
            updater.display()
        )));
    }
    unsafe {
        CloseHandle(process_info.hProcess);
        CloseHandle(process_info.hThread);
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn spawn_updater_detached(_updater: &Path) -> Result<(), UpdateLaunchError> {
    Err(UpdateLaunchError::UnsupportedPlatform)
}

/// Everything an update would do, decided and written out but not performed.
/// Everything an update would do, decided and written out but not performed.
///
/// This exists because "which install would be modified, and with elevation or
/// not?" has been the wrong answer before — a stale HKLM registration beside a
/// per-user one, or an orphan copy shadowing the real install. The plan is read
/// from the same functions a native apply path will use, so the diagnostic
/// cannot describe behaviour that differs from what the updater does.
pub fn update_plan_json(channel: UpdateChannel) -> String {
    let facts = crate::update_install::collect_install_facts();
    let target = crate::update_install::resolve_install_target(&facts);
    let installed = crate::update_install::installed_version(&target.root);
    let runtime = crate::update_install::runtime_executable(&target.root);

    let (status, latest, reason) = match fetch_releases() {
        Ok(releases) => {
            match select_release(
                &releases,
                channel,
                installed.as_deref().unwrap_or("0.0.0"),
            ) {
                UpdateCheck::Available { version } => ("update-available", Some(version), None),
                UpdateCheck::UpToDate { latest } => ("up-to-date", Some(latest), None),
                UpdateCheck::Failed { reason } => ("check-failed", None, Some(reason)),
            }
        }
        Err(reason) => ("check-failed", None, Some(reason)),
    };

    let assets = latest
        .as_deref()
        .map(crate::update_install::release_asset_names);

    serde_json::json!({
        "channel": channel.as_arg(),
        "status": status,
        "reason": reason,
        "installed_version": installed,
        "installed_root": target
            .root
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string(),
        "install_source": target.source.as_str(),
        "needs_elevation": target.needs_elevation,
        "runtime_executable": runtime.to_string_lossy(),
        "latest_version": latest,
        "setup_asset": assets.as_ref().map(|(setup, _)| setup.clone()),
        "manifest_asset": assets.as_ref().map(|(_, manifest)| manifest.clone()),
    })
    .to_string()
}

/// Ask GitHub whether a newer release exists, in process.
///
/// This used to start PowerShell and scrape `NEX_UPDATE_RESULT:` out of the
/// update script: 1.8 s of interpreter start for one HTTPS GET, and every
/// failure mode (no script, no interpreter, no network, unparseable output)
/// arrived as "up to date". Selecting a release is pure and tested; only the
/// fetch can fail, and now it says so.
pub fn check_update_available(channel: UpdateChannel) -> UpdateCheck {
    let releases = match fetch_releases() {
        Ok(releases) => releases,
        Err(reason) => return UpdateCheck::Failed { reason },
    };
    select_release(&releases, channel, running_version())
}

fn running_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub(crate) fn fetch_releases() -> Result<Vec<ReleaseTag>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(8))
        .timeout_read(std::time::Duration::from_secs(8))
        .build();
    let response = match agent
        .get(RELEASES_API)
        .set("User-Agent", RELEASES_USER_AGENT)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!("GitHub returned HTTP {code} for the release list"));
        }
        Err(ureq::Error::Transport(error)) => {
            return Err(format!("could not reach GitHub: {error}"));
        }
    };
    response
        .into_json::<Vec<ReleaseTag>>()
        .map_err(|error| format!("the release list was not readable: {error}"))
}

/// The selection rules, ported from `scripts/windows/update-nex.ps1` so the
/// in-process check cannot disagree with the updater that applies the update.
pub(crate) fn select_release(
    releases: &[ReleaseTag],
    channel: UpdateChannel,
    running: &str,
) -> UpdateCheck {
    let Some(newest) = newest_release(releases, channel) else {
        let channel_name = if channel == UpdateChannel::Beta {
            "beta"
        } else {
            "stable"
        };
        return UpdateCheck::Failed {
            reason: format!("no {channel_name} release found"),
        };
    };

    let latest = normalize_version(&newest.tag_name);
    if compare_versions(running, &latest) >= std::cmp::Ordering::Equal {
        return UpdateCheck::UpToDate { latest };
    }
    UpdateCheck::Available { version: latest }
}

/// The newest release on a channel: the one place that rule lives, shared by
/// the update check and the engine that installs.
pub(crate) fn newest_release(
    releases: &[ReleaseTag],
    channel: UpdateChannel,
) -> Option<&ReleaseTag> {
    let wants_beta = channel == UpdateChannel::Beta;
    releases
        .iter()
        .filter(|release| is_beta_release(release) == wants_beta)
        .filter(|release| !normalize_version(&release.tag_name).is_empty())
        .max_by(|left, right| {
            compare_versions(
                &normalize_version(&left.tag_name),
                &normalize_version(&right.tag_name),
            )
        })
}

/// A release is beta when GitHub flags it as a prerelease, or its tag says so.
fn is_beta_release(release: &ReleaseTag) -> bool {
    if release.prerelease {
        return true;
    }
    let tag = release.tag_name.as_str();
    match tag.find("-beta") {
        Some(index) => {
            let rest = &tag[index + "-beta".len()..];
            rest.is_empty() || rest.starts_with('.') || rest.starts_with('-')
        }
        None => false,
    }
}

/// Strip a leading `v`, and give a two-part version the patch it omits.
pub(crate) fn normalize_version(tag_or_version: &str) -> String {
    let trimmed = tag_or_version.trim();
    let without_prefix = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let (core, suffix) = match without_prefix.find(['-', '+']) {
        Some(index) => (&without_prefix[..index], &without_prefix[index..]),
        None => (without_prefix, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() == 2 && parts.iter().all(|part| is_numeric(part)) {
        return format!("{core}.0{suffix}");
    }
    without_prefix.to_string()
}

fn is_numeric(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit())
}

/// Numeric comparison of the version core, ignoring any `-`/`+` suffix, with
/// missing components treated as zero — the same rule the script's
/// `Compare-Versions` applies.
pub(crate) fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    fn core(value: &str) -> Vec<u64> {
        let trimmed = value.trim();
        let without_prefix = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let head = match without_prefix.find(['-', '+']) {
            Some(index) => &without_prefix[..index],
            None => without_prefix,
        };
        head.split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    }

    let left = core(left);
    let right = core(right);
    for index in 0..left.len().max(right.len()) {
        let l = left.get(index).copied().unwrap_or(0);
        let r = right.get(index).copied().unwrap_or(0);
        match l.cmp(&r) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::{
        check_jitter_ms, compare_versions, newest_release, normalize_version, select_release,
        panel_open_check_due, panel_open_check_gap, should_push, ReleaseAsset, ReleaseTag, UpdateChannel, UpdateCheck,
        PANEL_OPEN_CHECK_MIN_GAP_MS, UPDATE_CHECK_INTERVAL, UPDATE_CHECK_JITTER_DIVISOR,
    };
    use std::time::{Duration, Instant};

    fn release(tag: &str, prerelease: bool) -> ReleaseTag {
        ReleaseTag {
            tag_name: tag.to_string(),
            prerelease,
            assets: Vec::new(),
        }
    }

    #[test]
    fn the_newest_release_keeps_its_assets_for_the_engine() {
        // The check only needs a version, but the engine needs the URLs, so the
        // same selection has to carry them through.
        let mut with_assets = release("v3.4.0", false);
        with_assets.assets = vec![ReleaseAsset {
            name: "nex-3.4.0-windows-x64-setup.exe".into(),
            browser_download_url: "https://example.invalid/setup.exe".into(),
        }];
        let releases = vec![release("v3.3.0", false), with_assets];
        let newest = newest_release(&releases, UpdateChannel::Stable).expect("a stable release");
        assert_eq!(newest.tag_name, "v3.4.0");
        assert_eq!(newest.assets.len(), 1);
        assert_eq!(newest.assets[0].name, "nex-3.4.0-windows-x64-setup.exe");
    }

    #[test]
    fn versions_normalize_like_the_update_script() {
        assert_eq!(normalize_version("v3.3.0"), "3.3.0");
        assert_eq!(normalize_version("3.3"), "3.3.0");
        assert_eq!(normalize_version("3.3.0-beta.1"), "3.3.0-beta.1");
        assert_eq!(normalize_version("  v3.10.2  "), "3.10.2");
        assert_eq!(normalize_version(""), "");
    }

    #[test]
    fn versions_compare_numerically_not_lexically() {
        assert_eq!(compare_versions("3.10.0", "3.9.0"), std::cmp::Ordering::Greater);
        assert_eq!(compare_versions("3.3", "3.3.0"), std::cmp::Ordering::Equal);
        assert_eq!(compare_versions("v3.3.0", "3.3.1"), std::cmp::Ordering::Less);
        // A pre-release suffix never outranks its own release.
        assert_eq!(
            compare_versions("3.4.0-beta.2", "3.4.0"),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn the_newest_stable_release_wins_and_betas_are_skipped() {
        let releases = vec![
            release("v3.3.0", false),
            release("v3.10.0", false),
            release("v3.11.0-beta.1", true),
            release("v9.9.9", false),
        ];
        // v9.9.9 sorts highest, so it is the one that must not be a beta.
        assert_eq!(
            select_release(&releases, UpdateChannel::Stable, "3.3.0"),
            UpdateCheck::Available {
                version: "9.9.9".into()
            }
        );

        let stable_only = vec![release("v3.3.0", false), release("v3.10.0", false)];
        assert_eq!(
            select_release(&stable_only, UpdateChannel::Stable, "3.3.0"),
            UpdateCheck::Available {
                version: "3.10.0".into()
            }
        );
    }

    #[test]
    fn the_beta_channel_only_offers_betas() {
        let releases = vec![
            release("v3.3.0", false),
            release("v3.11.0-beta.1", true),
            release("v3.10.0-beta", true),
        ];
        assert_eq!(
            select_release(&releases, UpdateChannel::Beta, "3.3.0"),
            UpdateCheck::Available {
                version: "3.11.0-beta.1".into()
            }
        );
    }

    #[test]
    fn a_beta_tag_is_recognized_without_the_prerelease_flag() {
        let releases = vec![release("v3.12.0-beta.2", false)];
        assert_eq!(
            select_release(&releases, UpdateChannel::Stable, "3.3.0"),
            UpdateCheck::Failed {
                reason: "no stable release found".into()
            }
        );
        assert_eq!(
            select_release(&releases, UpdateChannel::Beta, "3.3.0"),
            UpdateCheck::Available {
                version: "3.12.0-beta.2".into()
            }
        );
    }

    #[test]
    fn running_the_newest_release_is_up_to_date_not_a_failed_check() {
        let releases = vec![release("v3.3.0", false)];
        assert_eq!(
            select_release(&releases, UpdateChannel::Stable, "3.3.0"),
            UpdateCheck::UpToDate {
                latest: "3.3.0".into()
            }
        );
        // A running build ahead of the published release is current too.
        assert_eq!(
            select_release(&releases, UpdateChannel::Stable, "3.4.0"),
            UpdateCheck::UpToDate {
                latest: "3.3.0".into()
            }
        );
    }

    // Measurement probe, not a gate: hits the network on purpose.
    #[test]
    #[ignore = "hits the GitHub release API"]
    fn what_the_live_check_answers_and_costs() {
        let started = std::time::Instant::now();
        let stable = super::check_update_available(UpdateChannel::Stable);
        let stable_ms = started.elapsed().as_millis();
        let started = std::time::Instant::now();
        let beta = super::check_update_available(UpdateChannel::Beta);
        let beta_ms = started.elapsed().as_millis();
        println!("LIVE stable: {stable:?} in {stable_ms} ms");
        println!("LIVE beta:   {beta:?} in {beta_ms} ms");
    }

    #[test]
    fn an_unreadable_release_list_is_a_failed_check_not_up_to_date() {
        // The defect this replaces: an empty or unparseable answer used to be
        // indistinguishable from "you are current".
        assert_eq!(
            select_release(&[], UpdateChannel::Stable, "3.3.0"),
            UpdateCheck::Failed {
                reason: "no stable release found".into()
            }
        );
        let untagged = vec![release("", false)];
        assert!(matches!(
            select_release(&untagged, UpdateChannel::Stable, "3.3.0"),
            UpdateCheck::Failed { .. }
        ));
    }

    /// Runs the real launcher once. Ignored by default because it starts a
    /// process and writes into the update cache.
    #[test]
    #[ignore]
    fn what_starting_the_updater_actually_does() {
        let updater = super::launch_native_updater().expect("the launcher should start");
        assert!(updater.is_file(), "{} should exist", updater.display());
        assert_eq!(updater.file_name().unwrap(), "NexUpdater.exe");
        // Let it finish so this test does not leave a process behind.
        std::thread::sleep(std::time::Duration::from_secs(20));
        assert!(updater.is_file());
    }

    #[test]
    fn the_updater_copy_is_not_a_runtime_image() {
        // The engine stops everything named in RUNTIME_IMAGES and skips only
        // its own pid. If the staged updater were one of those names, a run
        // started by the UI could kill the copy that is doing the updating.
        let name = "NexUpdater.exe";
        assert!(!crate::updater_apply::RUNTIME_IMAGES
            .iter()
            .any(|image| image.eq_ignore_ascii_case(name)));
    }

    #[test]
    fn a_check_runs_on_a_schedule_that_fits_the_api_budget() {
        // Unauthenticated GitHub allows 60 requests an hour per address, shared
        // with everything else on it. Chrome, Brave and Firefox settle on 5 to 7
        // hours; a session that lasts days needs the check to repeat at all, and
        // one every 5 hours is 5 requests a day.
        let per_day = (24 * 60 * 60) / UPDATE_CHECK_INTERVAL.as_secs();
        assert_eq!(per_day, 4, "a 5 hour cycle should be about 4-5 checks a day, got {per_day}");
        assert!(UPDATE_CHECK_INTERVAL.as_secs() >= 60 * 60, "never more than hourly");
        // The budget is per hour, so the hourly requirement is that one instance
        // cannot come close to it on its own.
        assert!(60 / UPDATE_CHECK_INTERVAL.as_secs().max(1) <= 1);
    }

    #[test]
    fn checks_are_spread_so_instances_do_not_synchronise() {
        // Several Nexes behind one address checking in lockstep would spend the
        // hourly budget in bursts and get refused for everyone.
        let offsets: Vec<u64> = (0..64)
            .map(|seed| check_jitter_ms(seed, UPDATE_CHECK_INTERVAL))
            .collect();
        let span_ms = UPDATE_CHECK_INTERVAL.as_millis() as u64 / UPDATE_CHECK_JITTER_DIVISOR;
        assert!(offsets.iter().all(|offset| *offset < span_ms));
        let distinct = {
            let mut sorted = offsets.clone();
            sorted.sort_unstable();
            sorted.dedup();
            sorted.len()
        };
        assert!(distinct > 50, "jitter should spread seeds, got {distinct} distinct of 64");
        // Stable per seed: two instances on one machine must not drift into the
        // same phase by accident, but one instance must not jitter per call.
        assert_eq!(
            check_jitter_ms(7, UPDATE_CHECK_INTERVAL),
            check_jitter_ms(7, UPDATE_CHECK_INTERVAL)
        );
        // The spread scales with the interval. It used to be a flat ten minutes,
        // which swallowed a shortened interval whole and made the repeat
        // unobservable; production still gets the same ~9 minutes at 5 hours.
        let short = std::time::Duration::from_secs(8);
        assert!(
            (0..64).all(|seed| check_jitter_ms(seed, short) < 1_000),
            "a short interval must not sleep out a long jitter"
        );
        assert!(span_ms >= 8 * 60 * 1000, "5 hours should spread by about 9 minutes");
    }

    #[test]
    fn the_panel_is_told_once_per_change_not_once_per_check() {
        // The first answer of a session seeds the state, so it always goes out.
        assert!(should_push(None, true));
        assert!(should_push(None, false));
        // Then only changes do. A 5 hour cycle repeating "still up to date" all
        // day is state churn for the page and one log line each time.
        assert!(!should_push(Some(false), false));
        assert!(!should_push(Some(true), true));
        // A release appearing, or one being withdrawn, is a change.
        assert!(should_push(Some(false), true));
        assert!(should_push(Some(true), false));
    }

    #[test]
    fn opening_the_panel_asks_so_the_button_appears_without_a_restart() {
        // The scheduled check is every 5 hours, so a release published just after
        // one waited nearly the whole cycle before the Update button appeared.
        // Opening the panel is when the button would be seen, so it is when to ask.
        let now = Instant::now();
        let gap = Duration::from_millis(PANEL_OPEN_CHECK_MIN_GAP_MS);
        assert!(panel_open_check_due(None, now, gap), "never checked is due");
        assert!(panel_open_check_due(Some(now), now + gap, gap));
        assert!(!panel_open_check_due(Some(now), now + gap - Duration::from_millis(1), gap));
        // Opening the panel twice in a minute is one check, not two. Two extra
        // requests an hour against the 60 GitHub allows is the whole budget rule.
        assert!(!panel_open_check_due(Some(now), now + Duration::from_secs(5), gap));
        assert!(PANEL_OPEN_CHECK_MIN_GAP_MS >= 15 * 60 * 1000);
        assert!(60 * 60 * 1000 / PANEL_OPEN_CHECK_MIN_GAP_MS <= 2);
    }
}
