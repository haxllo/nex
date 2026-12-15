[CmdletBinding()]
param([Parameter(Mandatory)] [string]$Updater)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'Only run on disposable hosted Windows.'
}
if (Get-Process NexUIProcess,NexHelper,NexIndexerProcess -ErrorAction SilentlyContinue) {
    throw 'Expected an idle runner without installed Nex processes.'
}

$exe = (Resolve-Path -LiteralPath $Updater).Path
$root = Join-Path $env:RUNNER_TEMP ("nex-offline-rollback-" + [guid]::NewGuid().ToString('N'))
$env:LOCALAPPDATA = Join-Path $root 'local'
$env:APPDATA = Join-Path $root 'roaming'
$env:NEX_OFFLINE_UPDATER_FIXTURE = Join-Path $root 'assets'
$env:NEX_SUPPRESS_STDIO = '0'
$cache = Join-Path $env:LOCALAPPDATA 'Nex\updates'
$target = Join-Path $env:LOCALAPPDATA 'Programs\Nex'
$bin = Join-Path $target 'bin'
$oldExe = Join-Path $bin 'NexUIProcess.exe'
$profile = Join-Path $bin 'NexUIProcess.exe.WebView2\EBWebView\Default\Local Storage\leveldb'
$marker = Join-Path $profile 'rollback-fixture.txt'
$setup = Join-Path $env:NEX_OFFLINE_UPDATER_FIXTURE 'setup.exe'
$env:NEX_ROLLBACK_FIXTURE_TARGET = $target
$env:NEX_ROLLBACK_FIXTURE_SIGNAL = Join-Path $root 'restarted.txt'
New-Item -ItemType Directory -Path $profile,$env:APPDATA,$env:NEX_OFFLINE_UPDATER_FIXTURE -Force | Out-Null
Set-Content -LiteralPath $marker -Value 'synthetic rollback data, not a WebView2 database'
$markerHash = (Get-FileHash -LiteralPath $marker).Hash

# Both executables are inert test sentinels. The pinned legacy updater engine
# itself is the real transaction driver, unchanged beyond the local asset seam.
$source = Join-Path $root 'sentinel.rs'
@'
use std::{env, fs, path::{Path, PathBuf}, process};
fn main() {
    let Some(target) = env::var_os("NEX_ROLLBACK_FIXTURE_TARGET").map(PathBuf::from) else {
        process::exit(91);
    };
    let exe = env::current_exe().unwrap();
    if exe.file_name().and_then(|s| s.to_str()) == Some("setup.exe") {
        let dir = env::args().find_map(|arg| {
            arg.strip_prefix("/DIR=").map(str::to_owned)
        });
        if dir.as_deref().map(Path::new) != Some(target.as_path()) || target.exists() {
            process::exit(92);
        }
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("incomplete-new-install.txt"), b"partial replacement").unwrap();
        process::exit(37);
    }
    let expected = target.join("bin").join("NexUIProcess.exe");
    if exe != expected || !env::args().any(|arg| arg == "--foreground") {
        process::exit(93);
    }
    fs::write(env::var_os("NEX_ROLLBACK_FIXTURE_SIGNAL").unwrap(), b"restored runtime launched").unwrap();
}
'@ | Set-Content -LiteralPath $source
& rustc --edition=2021 $source -o $setup
if ($LASTEXITCODE -ne 0) { throw 'Failed to compile the inert transaction sentinel.' }
Copy-Item -LiteralPath $setup -Destination $oldExe
$oldHash = (Get-FileHash -LiteralPath $oldExe).Hash
@{
    artifact = 'nex-3.5.3-windows-x64'
    version = '3.5.3'
    channel = 'stable'
    artifacts = @{ setup = @{ sha256 = (Get-FileHash -LiteralPath $setup).Hash.ToLowerInvariant() } }
} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $env:NEX_OFFLINE_UPDATER_FIXTURE 'manifest.json')

$copy = Join-Path $root 'NexUIProcess.exe'
Copy-Item -LiteralPath $exe -Destination $copy
$p = Start-Process -FilePath $copy -ArgumentList '--update','--foreground' -PassThru
try {
    if (-not $p.WaitForExit(90000)) { $p.Kill($true); throw 'The rollback fixture timed out.' }
    if ($p.ExitCode -eq 0) { throw 'A failed candidate was reported as a successful update.' }
} finally { $p.Dispose() }

$logs = @(Get-ChildItem -LiteralPath $cache -Filter updater.log -Recurse -File)
if ($logs.Count -ne 1) { throw 'Expected a single updater transaction.' }
$trace = Get-Content -LiteralPath $logs[0].FullName -Raw
Write-Host $trace
if ($trace -notmatch ('target=' + [regex]::Escape($target) + ' version=3\.5\.3 source=\S+ elevate=false') -or
    $trace -notmatch '\[2/5\] installer verified' -or
    $trace -notmatch 'installer exited with code 37' -or
    $trace -notmatch 'rollback complete: previous install restored' -or
    $trace -match 'update complete|ROLLBACK FAILED') {
    throw 'The installer did not fail after backup and through the expected rollback path.'
}
for ($i=0; $i -lt 50 -and -not (Test-Path -LiteralPath $env:NEX_ROLLBACK_FIXTURE_SIGNAL); $i++) {
    Start-Sleep -Milliseconds 200
}
if (-not (Test-Path -LiteralPath $env:NEX_ROLLBACK_FIXTURE_SIGNAL -PathType Leaf) -or
    (Get-Content -LiteralPath $env:NEX_ROLLBACK_FIXTURE_SIGNAL -Raw) -ne 'restored runtime launched' -or
    (Test-Path -LiteralPath (Join-Path $target 'incomplete-new-install.txt')) -or
    (Get-FileHash -LiteralPath $oldExe).Hash -ne $oldHash -or
    (Get-FileHash -LiteralPath $marker).Hash -ne $markerHash -or
    @(Get-ChildItem -LiteralPath (Join-Path $cache 'backups') -Force).Count -ne 0) {
    throw 'Rollback failed to restore and launch the exact old fixture or left a partial replacement.'
}
Write-Host 'The v3.5.2 engine rolled back the partial replacement, restored the exact synthetic data, and launched the restored sentinel.'
