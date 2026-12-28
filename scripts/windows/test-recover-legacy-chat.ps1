[CmdletBinding()]
param(
    [string]$ProbeExecutable,
    [string]$CandidateSetup,
    [string]$CandidateManifest,
    [string]$CandidateSeedDb,
    [string]$CandidateRecoveryProfile
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'Only run on a disposable Windows GitHub runner.'
}
Import-Module (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Force
$testInstaller = -not [string]::IsNullOrWhiteSpace($CandidateSetup)
if ($testInstaller) {
    if (-not $CandidateSeedDb -or -not $CandidateRecoveryProfile -or
        (Test-Path -LiteralPath $CandidateRecoveryProfile)) {
        throw 'Expected the closed seed database and a fresh recovery destination.'
    }
    $CandidateSetup = (Resolve-Path -LiteralPath $CandidateSetup).Path
    $manifest = Get-Content -LiteralPath $CandidateManifest -Raw | ConvertFrom-Json
    if ($manifest.ui_renderer -ne 'gpui' -or $manifest.version -ne '3.5.3' -or $manifest.signed -or
        (Get-FileHash -LiteralPath $CandidateSetup -Algorithm SHA256).Hash -ne $manifest.artifacts.setup.sha256) {
        throw 'Expected the matching unsigned version-advanced GPUI fixture.'
    }
} else {
    if (-not $ProbeExecutable) { throw 'The standalone archive check requires the WebView2 probe.' }
    $probe = (Resolve-Path -LiteralPath $ProbeExecutable).Path
}
$root = Join-Path $env:RUNNER_TEMP ("nex-chat-recovery-" + [guid]::NewGuid().ToString('N'))
if ($testInstaller) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if ($env:NEX_ARCHIVE_FIXTURE_SID -ne $identity.User.Value -or
        $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -or
        (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'Nex'))) {
        throw 'The installer fixture requires a fresh disposable standard-user profile.'
    }
    # The credential-launched driver must not depend on runneradmin's temp
    # directory when the Inno loader extracts and starts its child process.
    $env:TEMP = Join-Path $root 'temp'
    $env:TMP = $env:TEMP
    New-Item -ItemType Directory -Path $env:TEMP -Force | Out-Null
} else {
    $env:LOCALAPPDATA = Join-Path $root 'local'
}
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
if ($testInstaller) {
    $fixtureDb = Join-Path $profile $subpath
    New-Item -ItemType Directory -Path $fixtureDb -Force | Out-Null
    Get-ChildItem -LiteralPath $CandidateSeedDb -File |
        Where-Object { $_.Name -ne 'LOCK' } |
        Copy-Item -Destination $fixtureDb
} else {
    Invoke-StorageProbe 'seed' $profile
    Invoke-StorageProbe 'verify' $profile
}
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
if ($testInstaller) { Copy-Item -LiteralPath $CandidateSetup -Destination $setup }
else { Set-Content -LiteralPath $setup -Value 'fixture, not executed' }
Set-Content -LiteralPath (Join-Path $work 'updater.log') -Value @(
    "2026-12-15 22:00:00 channel=stable target=$install version=3.5.3 source=hkcu elevate=false",
    "2026-12-15 22:00:00 [3/5] backup at $backup",
    '2026-12-15 22:00:00 [4/5] running the installer'
)
if ($testInstaller) {
    $registeredLog = Get-Content -LiteralPath (Join-Path $work 'updater.log') -Raw
    Set-Content -LiteralPath (Join-Path $work 'updater.log') -Value ($registeredLog.Replace("target=$install version=", "target=$root version="))
    function Invoke-Candidate([string]$SetupLog) {
        # Wait for the loader and its children; the outer disposable job
        # enforces the timeout. Keep the original updater's setup.exe path.
        $arguments = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /CURRENTUSER /NEXUPDATER /DIR="{0}" /LOG="{1}" /TASKS=""' -f $install,$SetupLog
        $p = Start-Process -FilePath $setup -WorkingDirectory $work -ArgumentList $arguments -Wait -PassThru
        try {
            $code = $p.ExitCode
            Write-Host ('Candidate Setup returned {0} (0x{0:X8}).' -f $code)
            if (-not (Test-Path -LiteralPath $SetupLog -PathType Leaf)) {
                throw "Candidate Setup exited before writing its log (exit $code)."
            }
            return $code
        } finally { $p.Dispose() }
    }
    $installed = Join-Path $install 'bin\NexUIProcess.exe'
    $negativeLog = Join-Path $root 'candidate-rejected.log'
    $negativeCode = Invoke-Candidate $negativeLog
    $negativeTrace = Get-Content -LiteralPath $negativeLog -Raw
    if ($negativeCode -ne 7 -or (Test-Path -LiteralPath $installed) -or
        $negativeTrace -notmatch 'Could not archive legacy Local Storage' -or
        $negativeTrace -notmatch 'The updater log does not match the active per-user transaction' -or
        (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA "Nex\legacy-local-storage\$stamp"))) {
        Write-Host $negativeTrace
        throw 'The installer did not reject the mismatched transaction before copying files.'
    }
    Write-Host 'The installer refused the mismatched updater log before writing an archive or application files.'
    Set-Content -LiteralPath (Join-Path $work 'updater.log') -Value $registeredLog.TrimEnd()
    $setupLog = Join-Path $root 'candidate-ok.log'
    $code = Invoke-Candidate $setupLog
    $setupTrace = Get-Content -LiteralPath $setupLog -Raw
    if ($code -ne 0 -or $setupTrace -notmatch 'Legacy Local Storage archive confirmed before installation' -or
        -not (Test-Path -LiteralPath $installed -PathType Leaf) -or
        (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash -ne $manifest.artifacts.core_exe.sha256) {
        Write-Host $setupTrace
        throw "The version-advanced installer did not honor the handoff (exit $code)."
    }
} else {
    $result = Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install
    if ($result.Status -ne 'Archived') { throw 'Real WebView2 database did not archive.' }
}
Remove-Item -LiteralPath $backup -Recurse -Force
if (Test-Path -LiteralPath $backup) { throw 'Backup still present.' }

$archive = Join-Path $env:LOCALAPPDATA "Nex\legacy-local-storage\$stamp"
$restoredProfile = if ($testInstaller) { $CandidateRecoveryProfile } else { Join-Path $root 'restored-fixture-profile' }
$restoredDb = Join-Path $restoredProfile $subpath
New-Item -ItemType Directory -Path (Split-Path -Parent $restoredDb) -Force | Out-Null
Copy-Item -LiteralPath $archive -Destination $restoredDb -Recurse
if ($testInstaller) {
    Write-Host 'Unpublished GPUI installer confirmed preservation before install; mismatched transaction was blocked. Backup cleanup was simulated.'
} else {
    Invoke-StorageProbe 'verify' $restoredProfile
    Write-Host 'Recovered the exact synthetic Chat transcript from archived WebView2 Local Storage after removing the fixture updater backup.'
}
