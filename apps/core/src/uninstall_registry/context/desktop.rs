//! Match a launcher to one registered product, never choose the best fuzzy title.
//! Fresh checks use exactly the same evidence and matcher as catalogue publication.
use super::super::{UninstallEntry, UninstallSource};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Launcher {
    pub exe: Option<String>,
    pub id: Option<String>,
    /// Read from the exact AppsFolder item; NEVER executed. It can identify
    /// the corresponding ARP record, whose own command is re-read at confirm.
    pub registered_command: Option<String>,
}

// Validate before hitting the filesystem, and again after Windows supplies
// the on-disk spelling. Only ordinary drive-qualified paths are evidence.
fn dos_path(raw: &str) -> Option<String> {
    let text = raw.trim().trim_matches('"').replace('/', "\\");
    let path = text.trim_end_matches('\\');
    let bytes = path.as_bytes();
    (bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && &bytes[1..3] == b":\\"
        && path[3..].split('\\').all(|s| {
            !s.is_empty()
                && !s.ends_with(['.', ' '])
                && !s.contains([':', '"', '*', '?', '%', '<', '>', '|'])
                && !s.chars().any(char::is_control)
        }))
    .then(|| path.to_owned())
}

fn path_key(raw: &str) -> Option<String> {
    let path = dos_path(raw)?;
    #[cfg(target_os = "windows")]
    let path = {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLongPathNameW};
        const DRIVE_REMOTE: u32 = 4; // Win32 GetDriveTypeW return value.
        let drive = [u16::from(path.as_bytes()[0]), b':' as u16, b'\\' as u16, 0];
        if unsafe { GetDriveTypeW(drive.as_ptr()) } == DRIVE_REMOTE {
            return None;
        }
        match query_path_spelling(&path, GetLongPathNameW) {
            Some(long) => dos_path(&long)?,
            // Missing paths are common in ARP. Keep an ordinary lexical path,
            // but don't trust an unexpanded alias as a product-scoped root.
            None if path[3..].contains('~') => return None,
            None => path,
        }
    };
    Some(path.to_lowercase())
}

/// Use GetLongPathNameW (or GetShortPathNameW in tests), not canonicalize:
/// this is an 8.3 spelling conversion, not a symlink-following match.
/// Called in the off-thread catalogue/fresh-authorization paths.
#[cfg(target_os = "windows")]
fn query_path_spelling(
    path: &str,
    query: unsafe extern "system" fn(*const u16, *mut u16, u32) -> u32,
) -> Option<String> {
    let input: Vec<_> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buffer = [0_u16; 260];
    let len = unsafe { query(input.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    match len {
        0 => None,
        n if n < buffer.len() => String::from_utf16(&buffer[..n]).ok(),
        n if n <= 32_768 => {
            let mut buffer = vec![0; n];
            let len =
                unsafe { query(input.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
            (len > 0 && len < buffer.len())
                .then(|| String::from_utf16(&buffer[..len]).ok())
                .flatten()
        }
        _ => None,
    }
}

fn executable(raw: &str) -> Option<String> {
    let path = path_key(raw)?;
    path.ends_with(".exe").then_some(path)
}

fn display_path(value: &str) -> Option<String> {
    let value = value
        .rsplit_once(',')
        .filter(|(_, n)| n.trim().parse::<i32>().is_ok())
        .map_or(value, |(before, _)| before);
    executable(value)
}

fn command_parts(command: &str) -> Option<(String, String)> {
    let (exe, args) = super::super::split_uninstall_command(command).ok()?;
    Some((executable(&exe)?, args))
}

fn name_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn product_name(name: &str) -> String {
    let name = super::super::strip_parenthetical_segments(name);
    name_key(&super::super::strip_common_version_suffix(&name))
}

fn below(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('\\'))
}

// Do not claim Downloads, a profile, drive root or a generic shared install
// root as the owner of all executables beneath it. Require a product directory.
fn scoped_root(dir: &str) -> bool {
    let components: Vec<_> = dir[3..].split('\\').collect();
    components.len() >= 2
        && !matches!(
            components.last().copied(),
            Some(
                "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "apps"
                    | "applications"
                    | "local"
                    | "locallow"
                    | "roaming"
                    | "programs"
                    | "appdata"
                    | "temp"
                    | "downloads"
                    | "desktop"
                    | "documents"
                    | "common files"
                    | "windowsapps"
                    | "package cache"
            )
        )
        && !(components.len() == 2 && components[0] == "users")
}

fn stem(path: &str) -> &str {
    path.rsplit('\\')
        .next()
        .unwrap_or("")
        .strip_suffix(".exe")
        .unwrap_or("")
}

fn squirrel_id(full: &str) -> Option<(&str, &str)> {
    let rest = full.strip_prefix("com.squirrel.")?;
    let (package, executable) = rest.rsplit_once('.')?;
    (!package.is_empty() && !executable.is_empty()).then_some((package, executable))
}

pub(super) struct Registration<'a> {
    entry: &'a UninstallEntry,
    product: String,
    icon: Option<String>,
    root: Option<String>,
    uninstaller: Option<(String, String)>,
    registered_aumid: String,
}

impl<'a> Registration<'a> {
    pub fn new(entry: &'a UninstallEntry) -> Self {
        // Expand REG_EXPAND_SZ only once per registry snapshot, off render.
        fn expanded(value: &str) -> String {
            #[cfg(target_os = "windows")]
            if value.contains('%') {
                return super::super::expand_environment_strings(value);
            }
            value.to_owned()
        }
        let uninstaller = command_parts(&expanded(&entry.uninstall_command));
        let root = path_key(&expanded(&entry.install_location))
            .filter(|p| scoped_root(p))
            .or_else(|| {
                let (exe, args) = uninstaller.as_ref()?;
                let name = stem(exe);
                // Only a product-local uninstaller supplies a root; never infer
                // ownership from the location of msiexec, rundll32 or another broker.
                let product_uninstaller = name.starts_with("unins")
                    || (name == "update"
                        && args
                            .split_whitespace()
                            .any(|a| a.eq_ignore_ascii_case("--uninstall")));
                let (parent, _) = exe.rsplit_once('\\')?;
                (product_uninstaller && scoped_root(parent)).then(|| parent.to_string())
            });
        Self {
            entry,
            product: product_name(&entry.display_name),
            icon: display_path(&expanded(&entry.display_icon)),
            root,
            uninstaller,
            registered_aumid: entry.app_user_model_id.trim().to_ascii_lowercase(),
        }
    }

    fn identifies(&self, launcher: &Launcher, title: &str) -> bool {
        let exe = launcher.exe.as_deref();
        let id = launcher.id.as_deref();
        let exact_name = !title.is_empty() && title == self.product;
        if let Some(exe) = exe {
            let basename = name_key(stem(exe));
            // Chrome and "Google Chrome (64-bit)" can differ in display name;
            // an exact, non-broker executable corroborates the shortcut label.
            let is_generic = matches!(
                basename.as_str(),
                "update"
                    | "launcher"
                    | "setup"
                    | "msiexec"
                    | "cmd"
                    | "powershell"
                    | "rundll32"
                    | "explorer"
                    | "java"
                    | "javaw"
                    | "python"
                    | "pythonw"
                    | "wscript"
                    | "cscript"
            );
            if !is_generic
                && self.icon.as_deref() == Some(exe)
                && (exact_name
                    || (basename == title
                        && self
                            .entry
                            .display_name
                            .split(|c: char| !c.is_alphanumeric())
                            .any(|word| name_key(word) == title)))
            {
                return true;
            }
            if self.root.as_ref().is_some_and(|p| below(exe, p))
                && exact_name
                && (!is_generic
                    || (basename == "update"
                        && self.uninstaller.as_ref().is_some_and(|(u, a)| {
                            u == exe
                                && a.split_whitespace()
                                    .any(|a| a.eq_ignore_ascii_case("--uninstall"))
                        })))
            {
                return true;
            }
            // A per-user Spotify-style self-uninstaller need not set DisplayIcon or InstallLocation.
            if !is_generic
                && exact_name
                && self
                    .uninstaller
                    .as_ref()
                    .is_some_and(|(u, args)| u == exe && !args.is_empty())
            {
                return true;
            }
            // A contradictory concrete target (e.g. a portable copy elsewhere)
            // cannot be rescued by a familiar AppID, label or uninstall property.
            return false;
        }
        let Some(id) = id else { return false };
        if !self.registered_aumid.is_empty() && self.registered_aumid == id {
            return true;
        }
        if exact_name && let Some(command) = &launcher.registered_command {
            // Compare the entire value INCLUDING arguments (not a shared MSI executable).
            if command
                .trim()
                .eq_ignore_ascii_case(self.entry.uninstall_command.trim())
                || self
                    .entry
                    .fallback_uninstall_command
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(command.trim()))
            {
                return true;
            }
        }
        // Squirrel owns com.squirrel.<packageId>.<exe> and the same packageId
        // is used for its ARP subkey. Require the installer's own Update.exe
        // uninstall registration too; a suffix like ".Discord" alone proves nothing.
        if let Some((package, app)) = squirrel_id(id) {
            let key = self
                .entry
                .token
                .split_once(':')
                .map(|(_, k)| k)
                .unwrap_or("");
            let Some((exe, args)) = &self.uninstaller else {
                return false;
            };
            return exact_name
                && key.eq_ignore_ascii_case(package)
                && name_key(app) == title
                && stem(exe) == "update"
                && args
                    .split_whitespace()
                    .any(|a| a.eq_ignore_ascii_case("--uninstall"))
                && self.root.as_ref().is_some_and(|r| below(exe, r));
        }
        false
    }
}

pub(super) struct SystemRoot(String);

impl SystemRoot {
    pub(super) fn new(windows: &str) -> Option<Self> {
        path_key(windows).map(Self)
    }
}

pub(super) fn matching<'a>(
    profiles: &[Registration<'a>],
    title: &str,
    launcher: &Launcher,
    system: &SystemRoot,
) -> Option<&'a UninstallEntry> {
    if launcher.exe.as_deref().is_some_and(|p| below(p, &system.0))
        || launcher.id.as_deref().is_some_and(|id| {
            id.contains('!')
                || matches!(
                    id,
                    "microsoft.windows.explorer"
                        | "microsoft.windows.settings"
                        | "windows.immersivecontrolpanel"
                )
        })
    {
        return None;
    }
    let title = product_name(title);
    let mut owners = profiles
        .iter()
        .filter(|p| p.entry.source == UninstallSource::Registry && p.identifies(launcher, &title));
    let first = owners.next()?.entry;
    (owners.next().is_none() && !first.no_remove && !first.uninstall_command.trim().is_empty())
        .then_some(first)
}

#[cfg(target_os = "windows")]
pub(super) fn resolve(path: &str, roots: &[(String, PathBuf)]) -> Option<Launcher> {
    const PREFIX: &str = "shell:AppsFolder\\";
    let mut evidence = Launcher::default();
    let concrete = if path
        .get(..PREFIX.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(PREFIX))
    {
        let id = &path[PREFIX.len()..];
        if id.contains('!') {
            return None;
        }
        if let Some((guid, tail)) = id.split_once('\\')
            && guid.starts_with('{')
        {
            let (_, root) = roots.iter().find(|(k, _)| k.eq_ignore_ascii_case(guid))?;
            if !std::path::Path::new(tail)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return None;
            }
            root.join(tail).to_str()?.to_string()
        } else if dos_path(id).is_some() {
            id.to_owned()
        } else {
            if id.is_empty() || id.contains(['\\', '/', ':']) {
                return None;
            }
            evidence.id = Some(id.to_ascii_lowercase());
            let (target, command) = shell_evidence(path)?;
            evidence.registered_command = command;
            target.unwrap_or_default()
        }
    } else {
        path.to_owned()
    };
    if concrete.to_ascii_lowercase().ends_with(".lnk") {
        // Prefer the shell link's actual target over location/display text;
        // Update.exe and versioned executables will be joined to the installation.
        let target = shell_evidence(&concrete).and_then(|p| p.0).or_else(|| {
            crate::discovery::resolve_shortcut_target_for_discovery(std::path::Path::new(&concrete))
        });
        evidence.exe = target.as_deref().and_then(executable);
    } else {
        evidence.exe = executable(&concrete);
    }
    (evidence.exe.is_some() || evidence.id.is_some()).then_some(evidence)
}

#[cfg(target_os = "windows")]
fn shell_evidence(path: &str) -> Option<(Option<String>, Option<String>)> {
    use windows::Win32::{
        Foundation::{PROPERTYKEY, RPC_E_CHANGED_MODE},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            IShellItem2, PropertiesSystem::PSGetPropertyKeyFromName, SHCreateItemFromParsingName,
        },
    };
    use windows::core::{HSTRING, PCWSTR, w};
    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() }
            }
        }
    }
    // SAFETY: bindings own the COM object, and PWSTRs from GetString are
    // freed with the COM allocator before the originating apartment is left.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if init.is_err() && init != RPC_E_CHANGED_MODE {
            return None;
        }
        let _com = Apartment(init.is_ok());
        let Ok(item): windows::core::Result<IShellItem2> =
            SHCreateItemFromParsingName(&HSTRING::from(path), None)
        else {
            return None;
        };
        let get = |name: PCWSTR| -> Option<String> {
            let mut key = PROPERTYKEY::default();
            PSGetPropertyKeyFromName(name, &mut key).ok()?;
            let raw = item.GetString(&key).ok()?;
            let value = (!raw.is_null()).then(|| raw.to_string().ok()).flatten();
            CoTaskMemFree(Some(raw.0.cast()));
            value.filter(|v| !v.trim().is_empty())
        };
        let target = get(w!("System.Link.TargetParsingPath")).or_else(|| {
            get(w!("System.AppUserModel.RelaunchCommand"))
                .and_then(|cmd| command_parts(&cmd).map(|(exe, _)| exe))
        });
        Some((target, get(w!("System.AppUserModel.UninstallCommand"))))
    }
}

#[cfg(test)]
pub(super) fn test_executable(raw: &str) -> Option<Launcher> {
    Some(Launcher {
        exe: Some(executable(raw)?),
        ..Default::default()
    })
}

#[cfg(test)]
mod coverage {
    use super::*;
    fn row(path: &str) -> Launcher {
        test_executable(path).unwrap()
    }
    fn application(
        name: &str,
        location: &str,
        icon: &str,
        token: &str,
        cmd: &str,
    ) -> UninstallEntry {
        UninstallEntry {
            token: token.into(),
            display_name: name.into(),
            publisher: String::new(),
            display_icon: icon.into(),
            install_location: location.into(),
            uninstall_command: cmd.into(),
            fallback_uninstall_command: None,
            source: UninstallSource::Registry,
            no_remove: false,
            app_user_model_id: String::new(),
        }
    }
    fn owner<'a>(entries: &'a [UninstallEntry], title: &str, row: &Launcher) -> Option<&'a str> {
        let profiles = entries.iter().map(Registration::new).collect::<Vec<_>>();
        matching(&profiles, title, row, &SystemRoot::new(r"C:\Windows")?).map(|e| e.token.as_str())
    }
    #[test]
    fn gpui_squirrel_updater_versioned_binary_and_opaque_start_id_share_one_registered_owner() {
        let root = r"C:\Users\Ada\AppData\Local\Discord";
        let entries = [application(
            "Discord",
            root,
            r"C:\Users\Ada\AppData\Local\Discord\app-1.0.1\app.ico",
            "hkcu:Discord",
            r#""C:\Users\Ada\AppData\Local\Discord\Update.exe" --uninstall"#,
        )];
        for executable in ["Update.exe", r"app-1.0.2\Discord.exe"] {
            assert_eq!(
                owner(&entries, "Discord", &row(&format!(r"{root}\{executable}"))),
                Some("hkcu:Discord")
            );
        }
        let id = |id: &str| Launcher {
            id: Some(id.into()),
            ..Default::default()
        };
        assert_eq!(
            owner(&entries, "Discord", &id("com.squirrel.discord.discord")),
            Some("hkcu:Discord")
        );
        assert!(owner(&entries, "Discord", &id("com.squirrel.other.discord")).is_none());
        assert!(
            owner(
                &entries,
                "Discord",
                &row(r"C:\Users\Ada\AppData\Local\DiscordPTB\Update.exe")
            )
            .is_none()
        );
    }
    // Run in Windows CI: the only files touched are a temporary fake exe
    // and link. No registry edits, app launch, elevated action or uninstall.
    #[cfg(target_os = "windows")]
    #[test]
    fn gpui_windows_real_squirrel_shortcut_resolves_its_updater_not_the_lnk_filename() {
        use windows::Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IPersistFile,
            },
            UI::Shell::{IShellLinkW, ShellLink},
        };
        use windows::core::{HSTRING, Interface};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("ExampleApp");
        std::fs::create_dir(&root).unwrap();
        let exe = root.join("Update.exe");
        std::fs::write(&exe, b"test fixture; never run").unwrap();
        let shortcut = temp.path().join("Launcher.lnk");
        struct Apartment(bool);
        impl Drop for Apartment {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() }
                }
            }
        }
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            assert!(init.is_ok() || init == RPC_E_CHANGED_MODE);
            let _apartment = Apartment(init.is_ok());
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(exe.as_os_str())).unwrap();
            link.SetArguments(&HSTRING::from("--processStart ExampleApp.exe"))
                .unwrap();
            let file: IPersistFile = link.cast().unwrap();
            file.Save(&HSTRING::from(shortcut.as_os_str()), true)
                .unwrap();
        }
        let actual = resolve(shortcut.to_str().unwrap(), &[]).unwrap();
        assert_eq!(actual.exe, executable(exe.to_str().unwrap()));
        let exe = exe.to_str().unwrap();
        let root = root.to_str().unwrap();
        let existing = |root: &str, exe: &str| {
            [application(
                "ExampleApp",
                root,
                "",
                "hkcu:ExampleApp",
                &format!(r#""{exe}" --uninstall"#),
            )]
        };
        let registered = existing(root, exe);
        assert_eq!(
            owner(&registered, "ExampleApp", &actual),
            Some("hkcu:ExampleApp")
        );

        use windows_sys::Win32::Storage::FileSystem::{GetLongPathNameW, GetShortPathNameW};
        let long_root = query_path_spelling(root, GetLongPathNameW).unwrap();
        let long_exe = query_path_spelling(exe, GetLongPathNameW).unwrap();
        let long = existing(&long_root, &long_exe);
        assert_eq!(owner(&long, "ExampleApp", &actual), Some("hkcu:ExampleApp"));
        // Windows may have disabled creation of short names on this volume.
        // If it supplies a distinct spelling, exercise both directions.
        if let (Some(short_root), Some(short_exe)) = (
            query_path_spelling(root, GetShortPathNameW),
            query_path_spelling(exe, GetShortPathNameW),
        ) && !short_exe.eq_ignore_ascii_case(&long_exe)
        {
            assert_eq!(
                owner(&existing(&short_root, &short_exe), "ExampleApp", &actual),
                Some("hkcu:ExampleApp")
            );
            assert_eq!(
                owner(&long, "ExampleApp", &row(&short_exe)),
                Some("hkcu:ExampleApp")
            );
        }
        let other_root = temp.path().join("DifferentApp");
        std::fs::create_dir(&other_root).unwrap();
        let other = other_root.join("Update.exe");
        std::fs::write(&other, b"unrelated; never run").unwrap();
        assert!(owner(&registered, "ExampleApp", &row(other.to_str().unwrap())).is_none());
    }

    #[test]
    fn gpui_uninstall_path_key_rejects_device_unc_traversal_and_alternate_streams() {
        for path in [
            r"\\server\share\Example.exe",
            r"\\?\C:\Apps\Example.exe",
            r"\\.\C:\Apps\Example.exe",
            r"C:\Apps\..\Example.exe",
            r"C:\Apps.\Example.exe",
            r"C:\Apps \Example.exe",
            r"C:\Apps\Example.exe:other.exe",
            "C:\\Apps\\Example\0.exe",
        ] {
            assert!(path_key(path).is_none(), "accepted {path:?}");
        }
        assert_eq!(
            dos_path(r#""C:/Apps/Example.exe""#).as_deref(),
            Some(r"C:\Apps\Example.exe")
        );
    }

    #[test]
    fn gpui_per_user_self_uninstaller_works_without_icon_or_install_location() {
        let exe = r"C:\Users\Ada\AppData\Roaming\Spotify\Spotify.exe";
        let entries = [application(
            "Spotify",
            "",
            "",
            "hkcu:Spotify",
            &format!(r#""{exe}" /UNINSTALL"#),
        )];
        assert_eq!(owner(&entries, "Spotify", &row(exe)), Some("hkcu:Spotify"));
        assert!(owner(&entries, "Spotify", &row(r"D:\portable\Spotify.exe")).is_none());
    }
    #[test]
    fn gpui_actual_chrome_target_handles_different_display_name_and_localized_product_registration()
    {
        let root = r"C:\Program Files\Google\Chrome\Application";
        let exe = format!(r"{root}\chrome.exe");
        let entries = [application(
            "Google Chrome (64-bit)",
            root,
            &format!(r#""{exe}",-1"#),
            "hklm:Google Chrome",
            r#""C:\Program Files\Google\Chrome\Application\123.0.0\Installer\setup.exe" --uninstall"#,
        )];
        assert_eq!(
            owner(&entries, "Chrome", &row(&exe)),
            Some("hklm:Google Chrome")
        );
        let localized = [application(
            "写真編集 (64-bit)",
            r"D:\Tools\写真編集",
            "",
            "hklm:Photo",
            r"D:\Tools\写真編集\Uninstall.exe",
        )];
        assert_eq!(
            owner(
                &localized,
                "写真編集",
                &row(r"D:\Tools\写真編集\写真編集.exe")
            ),
            Some("hklm:Photo")
        );
        assert!(owner(&localized, "写真共有", &row(r"D:\Tools\写真編集\Wrong.exe")).is_none());
    }
    #[test]
    fn gpui_msi_needs_real_scoped_ownership_and_not_a_fuzzy_name_or_shared_broker() {
        let entries = [application(
            "Editor (User)",
            r"C:\Users\Ada\AppData\Local\Programs\Editor",
            "",
            "hkcu:{id}",
            "MsiExec.exe /X{product}",
        )];
        assert_eq!(
            owner(
                &entries,
                "Editor",
                &row(r"C:\Users\Ada\AppData\Local\Programs\Editor\Editor.exe")
            ),
            Some("hkcu:{id}")
        );
        let broad = [application(
            "Editor",
            r"C:\Users\Ada\AppData\Local\Programs",
            "",
            "hkcu:broad",
            "MsiExec.exe /X{other}",
        )];
        assert!(
            owner(
                &broad,
                "Editor",
                &row(r"C:\Users\Ada\AppData\Local\Programs\Editor\Editor.exe")
            )
            .is_none()
        );
        let duplicates = [entries[0].clone(), entries[0].clone()];
        assert!(
            owner(
                &duplicates,
                "Editor",
                &row(r"C:\Users\Ada\AppData\Local\Programs\Editor\Editor.exe")
            )
            .is_none()
        );
    }
    #[test]
    fn gpui_explicit_shell_or_registered_aumid_can_prove_an_opaque_identity_without_command_execution()
     {
        let mut entry = application("Acme Writer", "", "", "hkcu:Writer", "MsiExec.exe /X{1234}");
        entry.app_user_model_id = "Acme.Writer.Release".into();
        let entries = [entry];
        let mut launcher = Launcher {
            id: Some("acme.writer.release".into()),
            ..Default::default()
        };
        assert_eq!(owner(&entries, "Writer", &launcher), Some("hkcu:Writer"));
        launcher.id = Some("another.writer".into());
        assert!(owner(&entries, "Acme Writer", &launcher).is_none());
        launcher.registered_command = Some("MsiExec.exe /X{4321}".into());
        assert!(owner(&entries, "Acme Writer", &launcher).is_none());
        launcher.registered_command = Some("MsiExec.exe /X{1234}".into());
        assert_eq!(
            owner(&entries, "Acme Writer", &launcher),
            Some("hkcu:Writer")
        );
    }
}
