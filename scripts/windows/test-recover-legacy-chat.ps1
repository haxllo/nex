[CmdletBinding()]
param([Parameter(Mandatory)] [string]$ProbeExecutable)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'Only run on a disposable Windows GitHub runner.'
}
Import-Module (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Force
$probe = (Resolve-Path -LiteralPath $ProbeExecutable).Path
$root = Join-Path $env:RUNNER_TEMP ("nex-chat-recovery-" + [guid]::NewGuid().ToString('N'))
$env:LOCALAPPDATA = Join-Path $root 'local'
$install = Join-Path $root 'installed'
$profile = Join-Path $install 'bin\NexUIProcess.exe.WebView2'
$subpath = 'EBWebView\Default\Local Storage\leveldb'
$cache = Join-Path $env:LOCALAPPDATA 'Nex\updates'
$stamp = '20261215-220000'
$work = Join-Path $cache "nex-3.5.3-windows-x64-update-$stamp"
$setup = Join-Path $work 'setup.exe'
$backup = Join-Path $cache "backups\nex-backup-$stamp"

function Invoke-StorageProbe([string]$Mode, [string]$Directory) {
    $info = [System.Diagnostics.ProcessStartInfo]::new($probe)
    $info.UseShellExecute = $false
    $info.ArgumentList.Add($Mode)
    $info.ArgumentList.Add($Directory)
    $process = [System.Diagnostics.Process]::Start($info)
    try {
        if (-not $process.WaitForExit(45000)) {
            $process.Kill($true)
            throw "WebView2 probe timed out: $Mode"
        }
        if ($process.ExitCode -ne 0) { throw "WebView2 probe failed: $Mode, exit $($process.ExitCode)." }
    } finally {
        $process.Dispose()
    }
}

New-Item -ItemType Directory -Path $profile,$work,(Split-Path -Parent $backup) -Force | Out-Null
Invoke-StorageProbe 'seed' $profile
Invoke-StorageProbe 'verify' $profile
if (-not (Test-Path -LiteralPath (Join-Path $profile "$subpath\CURRENT") -PathType Leaf)) {
    throw 'WebView2 did not use the expected default-profile LevelDB layout.'
}

# Emulate the published updater's already reproduced move/cleanup sequence.
# The archive path must be derived from this work directory, not a profile search.
for ($attempt=1; ; $attempt++) {
    try { [IO.Directory]::Move($install, $backup); break }
    catch [System.IO.IOException] {
        if ($attempt -ge 6) { throw }
        Start-Sleep -Seconds 2
    }
}
Set-Content -LiteralPath $setup -Value 'fixture, not executed'
Set-Content -LiteralPath (Join-Path $work 'updater.log') -Value @(
    "2026-12-15 22:00:00 channel=stable target=$install version=3.5.3 source=hkcu elevate=false",
    "2026-12-15 22:00:00 [3/5] backup at $backup",
    '2026-12-15 22:00:00 [4/5] running the installer'
)
$result = Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install
if ($result.Status -ne 'Archived') { throw 'Real WebView2 database did not archive.' }
Remove-Item -LiteralPath $backup -Recurse -Force
if (Test-Path -LiteralPath $backup) { throw 'Backup still present.' }

$archive = Join-Path $env:LOCALAPPDATA "Nex\legacy-local-storage\$stamp"
$restoredProfile = Join-Path $root 'restored-fixture-profile'
$restoredDb = Join-Path $restoredProfile $subpath
New-Item -ItemType Directory -Path (Split-Path -Parent $restoredDb) -Force | Out-Null
Copy-Item -LiteralPath $archive -Destination $restoredDb -Recurse
Invoke-StorageProbe 'verify' $restoredProfile
Write-Host 'Recovered the exact synthetic Chat transcript from archived WebView2 Local Storage after removing the fixture updater backup.'
