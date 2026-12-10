//! Store apps are managed by Windows, not uninstalled by Nex. A current-user
//! package must explicitly be removable AND expose the exact Start app ID.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

type Inventory = HashMap<String, Arc<str>>;
const PREFIX: &str = "shell:AppsFolder\\";
const TTL: Duration = Duration::from_secs(15 * 60);
const MAX_BYTES: usize = 256 * 1024;

fn package_id(path: &str) -> Option<(&str, &str)> {
    if !path.get(..PREFIX.len())?.eq_ignore_ascii_case(PREFIX) {
        return None;
    }
    let id = &path[PREFIX.len()..];
    let (family, app) = id.split_once('!')?;
    let (name, publisher) = family.rsplit_once('_')?;
    let safe = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    };
    if name.len() > 50
        || !safe(name)
        || publisher.len() != 13
        || !publisher.bytes().all(|b| b.is_ascii_alphanumeric())
        || app.len() > 64
        || !safe(app)
        || name.eq_ignore_ascii_case("windows.immersivecontrolpanel")
    {
        return None;
    }
    Some((id, family))
}

/// Only admit a full package name belonging to this same family. The optional
/// policy fields must literally report False; omission is not permission.
fn parse_inventory(text: &str) -> Inventory {
    let mut out = HashMap::new();
    let mut conflicting = std::collections::HashSet::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let [id, full, "False", "False", "False"] = fields.as_slice() else {
            continue;
        };
        let path = format!("{PREFIX}{id}");
        let Some((id, family)) = package_id(&path) else {
            continue;
        };
        let parts: Vec<_> = full.split('_').collect();
        if parts.len() != 5
            || full.len() > 200
            || !full
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            || !format!("{}_{}", parts[0], parts[4]).eq_ignore_ascii_case(family)
        {
            continue;
        }
        let key = id.to_ascii_lowercase();
        let token = Arc::from(format!("store:{full}"));
        if out
            .insert(key.clone(), Arc::clone(&token))
            .is_some_and(|old| old != token)
        {
            conflicting.insert(key);
        }
    }
    for id in conflicting {
        out.remove(&id);
    }
    out
}

#[derive(Default)]
struct State {
    rows: Inventory,
    revision: u32,
    checked: Option<Instant>,
    loading: bool,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

pub(super) fn cached(path: &str) -> Option<(u32, Arc<str>)> {
    let (id, _) = package_id(path)?;
    let s = STATE.get()?.try_lock().ok()?;
    if s.checked?.elapsed() >= TTL * 2 {
        return None;
    }
    Some((s.revision, s.rows.get(&id.to_ascii_lowercase())?.clone()))
}

#[cfg(target_os = "windows")]
pub(super) fn warm_if_needed<'a>(paths: impl Iterator<Item = &'a str>) {
    if !paths.into_iter().any(|path| package_id(path).is_some()) {
        return;
    }
    let state = STATE.get_or_init(Default::default);
    {
        let Ok(mut s) = state.lock() else {
            return;
        };
        if s.loading || s.checked.is_some_and(|t| t.elapsed() < TTL) {
            return;
        }
        s.loading = true;
    }
    if std::thread::Builder::new()
        .name("nex-package-menu".into())
        .spawn(move || {
            let rows = read_inventory().unwrap_or_default();
            let changed = state.lock().is_ok_and(|mut s| {
                let changed = s.rows != rows;
                if changed {
                    s.revision = s.revision.wrapping_add(1);
                    s.rows = rows;
                }
                s.checked = Some(Instant::now());
                s.loading = false;
                changed
            });
            if changed {
                super::notify_changed();
            }
        })
        .is_err()
        && let Ok(mut s) = state.lock()
    {
        s.loading = false;
    }
}

#[cfg(target_os = "windows")]
fn read_inventory() -> Option<Inventory> {
    use std::{
        io::Read,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    // No renderer/query/identity is interpolated. Only the current user; no
    // manifest scans, package modification, elevated command or shell fallback.
    const PROBE: &str = r#"$ErrorActionPreference='Stop'
$packages=@{}
Get-AppxPackage -PackageTypeFilter Main | ForEach-Object {
 if (($_.NonRemovable -is [bool]) -and ($_.IsFramework -is [bool]) -and ($_.IsResourcePackage -is [bool])) {
   $family=$_.PackageFamilyName
   if ($packages.ContainsKey($family)) { $packages[$family]=$null } else { $packages[$family]=$_ }
 }
}
Get-StartApps | ForEach-Object {
 $id=$_.AppID
 if ($id -and $id.Contains('!')) {
   $p=$packages[$id.Split('!')[0]]
   if ($p) { [Console]::WriteLine(("{0}`t{1}`t{2}`t{3}`t{4}" -f $id,$p.PackageFullName,$p.NonRemovable,$p.IsFramework,$p.IsResourcePackage)) }
 }
}"#;
    let ps = std::path::PathBuf::from(std::env::var_os("SystemRoot")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(ps)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            PROBE,
        ])
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    let (tx, read) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = (&mut pipe)
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .ok()
            .map(|_| bytes);
        let _ = tx.send(result);
    });
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(8) => {
                std::thread::sleep(Duration::from_millis(40))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    if !ok {
        return None;
    }
    // An inherited pipe in a failing OS provider must not outlive the check.
    let data = read.recv_timeout(Duration::from_millis(250)).ok()??;
    if data.len() > MAX_BYTES {
        return None;
    }
    Some(parse_inventory(std::str::from_utf8(&data).ok()?))
}

fn settings_uri(rows: &Inventory, path: &str, expected: &str) -> Option<String> {
    let (id, family) = package_id(path)?;
    (rows.get(&id.to_ascii_lowercase())?.as_ref() == expected)
        .then(|| format!("ms-settings:appsfeatures-app?{family}"))
}

#[cfg(target_os = "windows")]
pub(crate) fn verify_async(
    path: String,
    token: Arc<str>,
    done: impl FnOnce(Option<String>) + Send + 'static,
) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::AcqRel) {
        return false;
    }
    if std::thread::Builder::new()
        .name("nex-package-recheck".into())
        .spawn(move || {
            let uri = read_inventory().and_then(|rows| settings_uri(&rows, &path, &token));
            BUSY.store(false, Ordering::Release);
            done(uri);
        })
        .is_err()
    {
        BUSY.store(false, Ordering::Release);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
    const FULL: &str = "SpotifyAB.SpotifyMusic_1.2.3.4_x64__zpdnekdrzrea0";
    #[test]
    fn gpui_store_manage_needs_exact_current_user_start_identity_and_explicit_removability() {
        let path = format!("{PREFIX}{ID}");
        let token = format!("store:{FULL}");
        let rows = parse_inventory(&format!("{ID}\t{FULL}\tFalse\tFalse\tFalse\n"));
        assert_eq!(
            settings_uri(&rows, &path, &token).as_deref(),
            Some("ms-settings:appsfeatures-app?SpotifyAB.SpotifyMusic_zpdnekdrzrea0")
        );
        assert!(settings_uri(&rows, &path, "store:old_version").is_none());
        assert!(settings_uri(&rows, &path.replace("!Spotify", "!Another"), &token).is_none());
        for policy in [
            "True\tFalse\tFalse",
            "\tFalse\tFalse",
            "False\tTrue\tFalse",
            "False\tFalse\tTrue",
        ] {
            assert!(parse_inventory(&format!("{ID}\t{FULL}\t{policy}")).is_empty());
        }
        assert!(package_id(&path.replace("Music_", "Music&other_")).is_none());
        assert!(package_id(r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel").is_none());
        assert!(
            parse_inventory(&format!(
                "{ID}\t{}\tFalse\tFalse\tFalse",
                FULL.replace("SpotifyMusic", "Other")
            ))
            .is_empty()
        );
    }
}
