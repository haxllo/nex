[CmdletBinding()]
param([Parameter(Mandatory)] [string]$LegacyCheckout)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'This temporary updater build is restricted to disposable hosted Windows.'
}
$legacy = (Resolve-Path -LiteralPath $LegacyCheckout).Path
$revision = (git -C $legacy rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $revision -ne 'b70a733103f2b59615cc775d5079d28535a95a9a') {
    throw 'Expected the exact source commit for public v3.5.2.'
}
$rel = 'apps/core/src/updater_apply.rs'
$blob = (git -C $legacy hash-object -- $rel).Trim()
if ($LASTEXITCODE -ne 0 -or $blob -ne '72251659e3c1f010b83b3f8a3dacf5d83e826103') {
    throw 'Unexpected or already edited v3.5.2 updater source.'
}
$file = Join-Path $legacy $rel
$source = [IO.File]::ReadAllText($file)
$replacements = [ordered]@{
    'let release = resolve_release(channel)?;' = 'let release = resolve_offline_fixture(channel)?;'
    'download(&release.manifest_url, &manifest_path)' = 'copy_offline_fixture(&release.manifest_url, &manifest_path)'
    'download(&release.setup_url, &setup_path)' = 'copy_offline_fixture(&release.setup_url, &setup_path)'
}
foreach ($key in $replacements.Keys) {
    if ([regex]::Matches($source, [regex]::Escape($key)).Count -ne 1) { throw 'Fixture seam drifted from pinned source.' }
    $source = $source.Replace($key, $replacements[$key])
}
$source += @'

#[cfg(windows)]
fn resolve_offline_fixture(channel: crate::updater::UpdateChannel) -> Result<ResolvedRelease, UpdateError> {
    if channel.as_arg() != "stable"
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        || std::env::var("GITHUB_REPOSITORY").as_deref() != Ok("haxllo/nex")
    {
        return Err(UpdateError::new(Stage::Check, "offline updater fixture is runner-only"));
    }

    Ok(ResolvedRelease {
        version: "3.5.3".into(),
        artifact: "nex-3.5.3-windows-x64".into(),
        setup_url: "setup.exe".into(),
        manifest_url: "manifest.json".into(),
    })
}

#[cfg(windows)]
fn copy_offline_fixture(name: &str, destination: &Path) -> Result<(), String> {
    if !matches!(name, "setup.exe" | "manifest.json") {
        return Err("unexpected offline updater asset".into());
    }
    let open_dir = |var: &str| -> Result<PathBuf, String> {
        let path = std::env::var_os(var).ok_or_else(|| format!("missing {var}"))?;
        PathBuf::from(path).canonicalize().map_err(|error| error.to_string())
    };
    let root = open_dir("RUNNER_TEMP")?;
    let bundle = open_dir("NEX_OFFLINE_UPDATER_FIXTURE")?;
    if bundle == root || !bundle.starts_with(&root) {
        return Err("offline asset bundle must be below RUNNER_TEMP".into());
    }
    let source = bundle.join(name).canonicalize().map_err(|error| error.to_string())?;
    if source.parent() != Some(bundle.as_path()) {
        return Err("offline asset escaped its bundle".into());
    }
    std::fs::copy(source, destination).map(|_| ()).map_err(|error| error.to_string())
}
'@
[IO.File]::WriteAllText($file, $source)
$changed = @(git -C $legacy diff --name-only)
if ($LASTEXITCODE -ne 0 -or $changed.Count -ne 1 -or $changed[0] -ne $rel) {
    throw 'Expected only the pinned updater source fixture seam to differ.'
}
Write-Host 'Prepared v3.5.2 test updater: only release selection and asset transport are replaced.'
