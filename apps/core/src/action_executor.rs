#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    EmptyPath,
    MissingPath(PathBuf),
    LaunchFailed { message: String, code: Option<i32> },
    /// The target resolved to something the system no longer has. Named this way
    /// instead of as a generic failure because it is a normal outcome of
    /// uninstalling a program, not a fault to diagnose.
    Gone { target: String },
    /// Structured launch failure with context for diagnostics
    Structured {
        path: String,
        kind: String,
        reason: String,
        code: Option<i32>,
    },
}

impl Display for LaunchError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyPath => write!(f, "empty path"),
            Self::MissingPath(path) => write!(f, "path does not exist: {}", path.display()),
            Self::Gone { target } => write!(f, "{target} is no longer installed"),
            Self::LaunchFailed { message, code } => {
                if let Some(code) = code {
                    write!(f, "launch failed: {message} (code {code})")
                } else {
                    write!(f, "launch failed: {message}")
                }
            }
            Self::Structured { path, kind, reason, code } => {
                if let Some(code) = code {
                    write!(f, "launch failed [{kind}]: {path} - {reason} (code {code})")
                } else {
                    write!(f, "launch failed [{kind}]: {path} - {reason}")
                }
            }
        }
    }
}

impl std::error::Error for LaunchError {}

/// Every path a test run asked the shell to open.
///
/// Tests must not reach `ShellExecuteW`: launching a file with an
/// unassociated extension (a temp `.tmp`, as the launch-flow test used) opens
/// the shell's "Pick an app" dialog, and the call does not return until
/// someone dismisses it. That made a unit test wait for a human and report as
/// a 20-minute hang. Recording the request instead keeps the test hermetic and
/// lets it assert what was launched.
#[cfg(test)]
static TEST_LAUNCHES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
thread_local! {
    /// Counts real (unmemoised) resolutions so a test can prove the memo works.
    static RESOLVER_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Records a launch instead of performing one, under test.
#[cfg(test)]
fn record_test_launch(target: &str) -> bool {
    if let Ok(mut launches) = TEST_LAUNCHES.lock() {
        launches.push(target.to_string());
    }
    true
}

/// Set by tests so nothing is opened on the machine running them.
///
/// Unit tests set it by construction; integration tests link the normal
/// library, so they call [`set_shell_launches_suppressed`] instead. Without
/// this, a test that launches a file runs the shell for real: a temp file with
/// no association opens the "Pick an app" dialog and the call blocks until
/// someone dismisses it.
static SHELL_LAUNCHES_SUPPRESSED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(cfg!(test));

/// Suppress real launches. Tests only; nothing in the app calls this.
#[doc(hidden)]
pub fn set_shell_launches_suppressed(suppressed: bool) {
    SHELL_LAUNCHES_SUPPRESSED
        .store(suppressed, std::sync::atomic::Ordering::Relaxed);
}

/// True when launches must be recorded rather than performed.
pub(crate) fn shell_launches_suppressed() -> bool {
    SHELL_LAUNCHES_SUPPRESSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Returns true when the caller must return success without launching.
fn suppress_launch(target: &str) -> bool {
    if !shell_launches_suppressed() {
        return false;
    }
    #[cfg(test)]
    record_test_launch(target);
    #[cfg(not(test))]
    let _ = target;
    true
}

/// Take the launches recorded during this test, clearing the list.
#[cfg(test)]
pub(crate) fn take_test_launches() -> Vec<String> {
    TEST_LAUNCHES
        .lock()
        .map(|mut launches| std::mem::take(&mut *launches))
        .unwrap_or_default()
}

pub fn launch_path(path: &str) -> Result<(), LaunchError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(LaunchError::EmptyPath);
    }

    if is_non_filesystem_open_target(trimmed) {
        return launch_open(trimmed);
    }

    let candidate = Path::new(trimmed);
    if !candidate.exists() {
        return Err(LaunchError::MissingPath(candidate.to_path_buf()));
    }

    launch_existing_path(candidate)?;

    Ok(())
}

pub fn launch_open_target(target: &str) -> Result<(), LaunchError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(LaunchError::EmptyPath);
    }
    launch_open(trimmed)
}

pub fn launch_as_admin(target: &str) -> Result<(), LaunchError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(LaunchError::EmptyPath);
    }
    launch_runas(trimmed)
}

#[cfg(target_os = "windows")]
fn launch_existing_path(candidate: &Path) -> Result<(), LaunchError> {
    let target = candidate.to_string_lossy().into_owned();
    launch_open(&target)
}

#[cfg(target_os = "windows")]
fn launch_open(target: &str) -> Result<(), LaunchError> {
    // The shell branch decides for itself whether the target still resolves, so it
    // is taken before the test-only suppression: otherwise a `shell:` identity
    // whose program is gone would be reported as a successful launch.
    if target.trim().to_ascii_lowercase().starts_with("shell:") {
        return launch_shell_target(target);
    }
    if suppress_launch(target) {
        return Ok(());
    }

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    // Safety: AllowSetForegroundWindow(ASFW_ANY) grants the spawned process
    // permission to SetForegroundWindow its own window. Without this, the
    // launched program opens behind nex's overlay because the overlay still
    // owns foreground when ShellExecuteW returns.
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }

    let wide_target = to_wide(&target);

    // For directories, ask the shell to *explore* rather than *open*:
    // the default "open" verb goes through the file-association lookup,
    // and folders without a registered association (e.g. dot-prefixed
    // directories like `.codex`, `.config`) trigger an "Open with"
    // dialog. `explore` is the verb Explorer uses to open a folder
    // window and bypasses association lookup.
    let wide_verb_explore: Vec<u16> = "explore".encode_utf16().chain(std::iter::once(0)).collect();
    let verb_ptr = if Path::new(target).is_dir() {
        wide_verb_explore.as_ptr()
    } else {
        std::ptr::null()
    };

    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb_ptr,
            wide_target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    if result <= 32 {
        let kind = if Path::new(target).is_dir() { "directory" } else { "file" };
        return Err(LaunchError::Structured {
            path: target.to_string(),
            kind: kind.to_string(),
            reason: format!("ShellExecuteW returned {}", result),
            code: Some(result as i32),
        });
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn launch_runas(target: &str) -> Result<(), LaunchError> {
    if suppress_launch(target) {
        return Ok(());
    }
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY, SW_SHOWNORMAL};

    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }

    let wide_target = to_wide(target);
    let wide_verb: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();

    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide_verb.as_ptr(),
            wide_target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    if result <= 32 {
        return Err(LaunchError::Structured {
            path: target.to_string(),
            kind: "elevated".to_string(),
            reason: format!("ShellExecuteW runas returned {}", result),
            code: Some(result as i32),
        });
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn launch_runas(_target: &str) -> Result<(), LaunchError> {
    Err(LaunchError::LaunchFailed {
        message: "runas not available on this platform".into(),
        code: None,
    })
}

/// Windows "Open File Location": open Explorer on the item's containing
/// directory with the item itself selected. Works for files and folders;
/// non-filesystem targets (shell:/ms-settings: URIs, .cpl dialogs) are
/// rejected by the caller.
#[cfg(target_os = "windows")]
pub fn open_file_location(target: &str) -> Result<(), LaunchError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(LaunchError::EmptyPath);
    }
    // Explorer treats a trailing backslash as "select the last fragment"
    // and then fails to select anything; strip it so every path variant
    // (file, folder, drive root) ends without one.
    let clean = trimmed.trim_end_matches('\\');
    if clean.is_empty() {
        return Err(LaunchError::EmptyPath);
    }

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }

    let select_arg = format!("/select,\"{clean}\"");
    let wide_explorer = to_wide("explorer.exe");
    let wide_params = to_wide(&select_arg);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            wide_explorer.as_ptr(),
            wide_params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    if result <= 32 {
        return Err(LaunchError::Structured {
            path: clean.to_string(),
            kind: "location".to_string(),
            reason: format!("ShellExecuteW returned {}", result),
            code: Some(result as i32),
        });
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn open_file_location(target: &str) -> Result<(), LaunchError> {
    let _ = target;
    Err(LaunchError::LaunchFailed {
        message: "open file location not available on this platform".into(),
        code: None,
    })
}

/// Resolve the `shell:AppsFolder\…` start-menu path forms to a real
/// filesystem path by expanding the GUID with SHGetKnownFolderPath. Three
/// alias shapes flow through here:
/// 1. `{KNOWNFOLDER-GUID}\relative\path` — a known-folder alias with a real
///    file tail (Program Files / System32 shortcuts).
/// 2. `C:\…\path` — the drive path embedded right after the prefix
///    (legacy indexing wrote these verbatim behind the alias).
/// 3. A bare app alias (AUMID): UWP packages ("…!App") have no file and
///    return None; desktop-program AUMIDs resolve through the uninstall
///    registry map ("Brave" → brave.exe, Squirrel "Discord…" → install dir).
/// Resolves a `shell:AppsFolder\...` row target to a real filesystem path.
///
/// Memoised: the overlay builds its JSON on the tao event-loop thread, which
/// also pumps the low-level keyboard hook, and it calls this once per row on
/// every push. Shape 3 clones the whole uninstall entry list per call and
/// stats candidate paths up to three times, so an unmemoised row cost was paid
/// again on every keystroke. Results - including misses - are kept briefly so
/// an app that gets installed or updated is picked up without a restart.
#[cfg(target_os = "windows")]
pub fn resolve_shell_appsfolder_path(value: &str) -> Option<String> {
    let key = value.trim();
    if key.is_empty() {
        return None;
    }
    let now = std::time::Instant::now();
    let memo = RESOLVED_PATHS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    {
        let mut map = memo.lock().unwrap_or_else(|error| error.into_inner());
        if let Some((resolved, at)) = map.get(key) {
            if now.duration_since(*at) < RESOLVED_PATH_TTL {
                return resolved.clone();
            }
            map.remove(key);
        }
    }
    let resolved = resolve_shell_appsfolder_path_uncached(key);
    {
        let mut map = memo.lock().unwrap_or_else(|error| error.into_inner());
        if map.len() >= RESOLVED_PATH_LIMIT {
            map.clear();
        }
        map.insert(key.to_string(), (resolved.clone(), now));
    }
    resolved
}

/// How long a resolution is trusted. Long enough to cover a session's worth of
/// pushes, short enough that reinstalling a program fixes its path.
#[cfg(target_os = "windows")]
const RESOLVED_PATH_TTL: std::time::Duration = std::time::Duration::from_secs(120);

#[cfg(target_os = "windows")]
const RESOLVED_PATH_LIMIT: usize = 512;

#[cfg(target_os = "windows")]
static RESOLVED_PATHS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, (Option<String>, std::time::Instant)>>,
> = std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
fn resolve_shell_appsfolder_path_uncached(value: &str) -> Option<String> {
    #[cfg(test)]
    RESOLVER_CALLS.with(|calls| calls.set(calls.get() + 1));
    const TOKEN: &str = "shell:appsfolder\\";
    let trimmed = value.trim();
    if !trimmed.to_ascii_lowercase().starts_with(TOKEN) {
        return None;
    }
    let rest = trimmed.get(TOKEN.len()..)?.trim();
    if rest.is_empty() {
        return None;
    }

    // Shape 1: known-folder GUID alias with a relative tail.
    if let Some((first, tail)) = rest.split_once('\\') {
        let segment = first.trim_start_matches('{').trim_end_matches('}');
        if segment.len() == 36 {
            if let (Some(guid), Some(folder)) =
                (parse_guid(segment), parse_guid(segment).and_then(|g| known_folder_path(&g)))
            {
                let base = folder.trim_end_matches('\\');
                if tail.is_empty() {
                    return Some(base.to_string());
                }
                let candidate = format!("{base}\\{tail}");
                // Only hand back paths that actually exist; a missing tail
                // means the alias did not mirror a real file.
                std::fs::metadata(&candidate).ok()?;
                Some(candidate)
            } else {
                // Real GUID-shaped alias that failed to resolve — not an
                // AUMID, don't cross-lookup against the uninstall map.
                None
            }
        } else if looks_like_filesystem_path(rest) {
            // Shape 2: drive path embedded directly after the prefix.
            if std::fs::metadata(rest).is_ok() {
                Some(rest.to_string())
            } else {
                None
            }
        } else {
            // Shape 3: desktop-program AUMID without a backslash. UWP
            // packages ("…!App") are rejected inside the lookup.
            crate::uninstall_registry::app_path_by_aumid(rest)
        }
    } else {
        // No backslash at all: the whole remainder is one alias.
        if looks_like_filesystem_path(rest) && std::fs::metadata(rest).is_ok() {
            return Some(rest.to_string());
        }
        crate::uninstall_registry::app_path_by_aumid(rest)
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn known_folder_path(folder: &windows_sys::core::GUID) -> Option<String> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

    let mut out: windows_sys::core::PWSTR = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(folder, 0, std::ptr::null_mut(), &mut out) };
    if hr != 0 || out.is_null() {
        return None;
    }
    unsafe {
        let mut len = 0usize;
        while *out.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(out, len));
        CoTaskMemFree(out.cast());
        Some(text)
    }
}

#[cfg(target_os = "windows")]
fn parse_guid(text: &str) -> Option<windows_sys::core::GUID> {
    if text.len() != 36 {
        return None;
    }
    let compact: String = text.chars().filter(|c| *c != '-').collect();
    if compact.len() != 32 || !compact.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hex = |from: usize, to: usize| u32::from_str_radix(&compact[from..to], 16).ok();
    let data1 = hex(0, 8)?;
    let data2 = hex(8, 12)? as u16;
    let data3 = hex(12, 16)? as u16;
    let bytes_a = hex(16, 20)?; // data4[0..2]
    let bytes_b = hex(20, 24)?; // data4[2..4]
    let bytes_c = hex(24, 28)?; // data4[4..6]
    let bytes_d = hex(28, 32)?; // data4[6..8]
    Some(windows_sys::core::GUID {
        data1,
        data2,
        data3,
        data4: [
            (bytes_a >> 8) as u8,
            bytes_a as u8,
            (bytes_b >> 8) as u8,
            bytes_b as u8,
            (bytes_c >> 8) as u8,
            bytes_c as u8,
            (bytes_d >> 8) as u8,
            bytes_d as u8,
        ],
    })
}

#[cfg(not(target_os = "windows"))]
pub fn resolve_shell_appsfolder_path(_value: &str) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
fn launch_shell_target(target: &str) -> Result<(), LaunchError> {
    // Explorer answers an argument it cannot resolve by opening its default
    // folder, so handing it a `shell:` identity whose program has been
    // uninstalled silently opened Documents instead. Say what happened. This is
    // checked before the test-only launch suppression, because it is a decision
    // about the target rather than a side effect of launching it.
    if !crate::app_target::shell_target_resolves(target) {
        return Err(LaunchError::Gone {
            target: gone_target_name(target),
        });
    }
    if suppress_launch(target) {
        return Ok(());
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY;
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
    std::process::Command::new("explorer.exe")
        .arg(target)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|error| LaunchError::Structured {
            path: target.to_string(),
            kind: "shell".to_string(),
            reason: format!("explorer.exe spawn failed: {error}"),
            code: None,
        })?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn launch_existing_path(_candidate: &Path) -> Result<(), LaunchError> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn launch_open(_target: &str) -> Result<(), LaunchError> {
    Ok(())
}

/// The name to put in front of "is no longer installed".
///
/// A `shell:` identity carries either an absolute path or an app id
/// (`Chrome`, `Spotify.Raycast_...!App`), and neither reads well raw, so a
/// path-shaped tail gives up its stem and anything else is kept whole.
#[cfg(target_os = "windows")]
fn gone_target_name(target: &str) -> String {
    let tail = target
        .strip_prefix("shell:AppsFolder\\")
        .or_else(|| target.strip_prefix("shell:appsfolder\\"))
        .unwrap_or(target)
        .trim()
        .trim_end_matches(['\\', '/']);

    let path = std::path::Path::new(tail);
    match path.file_stem().map(|stem| stem.to_string_lossy().into_owned()) {
        Some(stem) if !stem.is_empty() && path.extension().is_some() => stem,
        _ if !tail.is_empty() => tail.to_string(),
        _ => target.to_string(),
    }
}

#[cfg(target_os = "windows")]
fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn is_non_filesystem_open_target(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }

    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("shell:") || lowered.starts_with("ms-") {
        return true;
    }

    if trimmed.contains("://") {
        return true;
    }

    !looks_like_filesystem_path(trimmed)
}

fn looks_like_filesystem_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }

    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

#[cfg(all(test, target_os = "windows"))]
mod shell_resolver_probe {
    use super::resolve_shell_appsfolder_path;

    /// An uninstalled program's `shell:` row used to be handed to Explorer, which
    /// answered by opening its default folder and reporting success. The row is
    /// pruned now, but a click between the uninstall and the next app pass still
    /// reached the launch, so this is where it has to be caught.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_shell_target_whose_program_is_gone_is_reported() {
        use super::launch_open;

        let error = launch_open("shell:AppsFolder\\C:\\NexNoSuchDirectory\\Gone.exe")
            .expect_err("a missing target must not launch");
        assert!(
            matches!(error, super::LaunchError::Gone { .. }),
            "expected Gone, got {error:?}"
        );
        assert_eq!(error.to_string(), "Gone is no longer installed");
    }

    /// The overlay resolves every row's target on every push from the UI
    /// thread - the same thread that pumps the keyboard hook. Twenty pushes for
    /// one row must cost one resolution, not twenty.
    #[test]
    fn repeated_pushes_resolve_a_row_target_once() {
        let unique = r"shell:AppsFolder\C:\NexNoSuchDirectory\MemoProbe.exe";
        for _ in 0..20 {
            assert_eq!(super::resolve_shell_appsfolder_path(unique), None);
        }
        let calls = super::RESOLVER_CALLS.with(|calls| calls.get());
        assert!(calls <= 1, "expected the memo to answer, but the resolver ran {calls} times");
    }

    #[test]
    fn resolves_pinned_app_targets() {
        // Shape 2: drive path embedded after the alias prefix. Use a path
        // that exists on every Windows install so the test is CI-safe.
        assert_eq!(
            resolve_shell_appsfolder_path("shell:AppsFolder\\C:\\Windows\\System32\\notepad.exe"),
            Some("C:\\Windows\\System32\\notepad.exe".to_string())
        );
        // Shape 1: known-folder GUID alias with file tail.
        let guid = resolve_shell_appsfolder_path("shell:AppsFolder\\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\charmap.exe");
        assert_eq!(guid.as_deref().map(|p| p.to_ascii_lowercase()).as_deref(), Some("c:\\windows\\system32\\charmap.exe"));
        // Shape 3: desktop AUMID resolved through the uninstall registry.
        let brave = resolve_shell_appsfolder_path("shell:AppsFolder\\Brave");
        if brave.is_some() {
            assert!(brave.as_deref().unwrap_or_default().to_ascii_lowercase().contains("brave.exe"));
        }
        // Shape 3 fallback: Squirrel AUMID, no DisplayIcon → install exe.
        let discord = resolve_shell_appsfolder_path("shell:AppsFolder\\com.squirrel.Discord.Discord");
        if discord.is_some() {
            assert!(discord.as_deref().unwrap_or_default().to_ascii_lowercase().ends_with("discord.exe"));
        }
        // UWP AUMID stays unresolved.
        assert_eq!(
            resolve_shell_appsfolder_path("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            None
        );
    }
}
