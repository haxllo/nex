param()

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex' -or
    [string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
    throw 'This probe runs only on a disposable GitHub-hosted Windows runner for haxllo/nex.'
}
if (Get-Process NexUIProcess,NexIndexerProcess,NexHelper -ErrorAction SilentlyContinue) {
    throw 'There is already a Nex process on the runner.'
}

function Invoke-Nex([string]$Executable, [string[]]$Arguments, [int]$TimeoutSeconds = 180) {
    $info = [System.Diagnostics.ProcessStartInfo]::new($Executable)
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::Start($info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
            $process.Kill($true)
            throw "Nex probe timed out: $Arguments"
        }
        if (-not $stdout.Wait(5000) -or -not $stderr.Wait(5000)) {
            throw "Nex probe did not close its output streams: $Arguments"
        }
        if ($process.ExitCode -ne 0) {
            throw "Nex probe failed: $Arguments (exit $($process.ExitCode)): $($stdout.Result) $($stderr.Result)"
        }
        return $stdout.Result
    } finally {
        $process.Dispose()
    }
}

$version = '3.5.2'
$assets = "https://github.com/haxllo/nex/releases/download/v$version"
$name = "nex-$version-windows-x64"
$root = Join-Path $env:RUNNER_TEMP ("nex-legacy-updater-" + [Guid]::NewGuid().ToString('N'))
$install = Join-Path $root 'installed'
$setup = Join-Path $root 'legacy-setup.exe'
$publishedManifest = Join-Path $root 'published-manifest.json'
$env:LOCALAPPDATA = Join-Path $root 'local-appdata'
$env:APPDATA = Join-Path $root 'roaming-appdata'
$env:NEX_SUPPRESS_STDIO = '0'
New-Item -ItemType Directory -Path $root,$env:LOCALAPPDATA,$env:APPDATA | Out-Null
Invoke-WebRequest -Uri "$assets/$name-setup.exe" -OutFile $setup -TimeoutSec 120
Invoke-WebRequest -Uri "$assets/$name-manifest.json" -OutFile $publishedManifest -TimeoutSec 60
if ((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash -ne '5c98614a520b9156d9123726d0a414b05fadb0d4843fb2b07412d4e0d3f1e954' -or
    (Get-FileHash -LiteralPath $publishedManifest -Algorithm SHA256).Hash -ne '7c0d63c50aec679bee781bd0eea90e247a492469977aae62151ee7775c342dd0') {
    throw 'Published installer or manifest differs from the pinned v3.5.2 fixture.'
}
$manifest = Get-Content -LiteralPath $publishedManifest -Raw | ConvertFrom-Json
$exe = Join-Path $install 'bin\NexUIProcess.exe'
$cache = Join-Path $env:LOCALAPPDATA 'Nex\updates'
try {
    $first = Start-Process -FilePath $setup -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-','/CURRENTUSER','/NEXUPDATER',"/DIR=""$install""",'/TASKS=""' -PassThru
    if (-not $first.WaitForExit(90000)) {
        $first.Kill($true)
        throw 'Pinned legacy installer timed out.'
    }
    if ($first.ExitCode -ne 0 -or (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $manifest.artifacts.core_exe.sha256) {
        throw 'Pinned legacy installer did not lay down the expected UI executable.'
    }

    # The in-app updater runs from a detached copy. Copy to a directory not
    # named bin so the explicit test installation must resolve via registration.
    $updateExe = Join-Path $root 'NexUIProcess.exe'
    Copy-Item -LiteralPath $exe -Destination $updateExe
    $plan = (Invoke-Nex $updateExe @('--update-plan', '--foreground') 40) | ConvertFrom-Json
    if ($plan.installed_root -ne $install -or $plan.installed_version -ne $version -or
        $plan.latest_version -ne $version -or $plan.channel -ne 'stable' -or
        $plan.status -ne 'up-to-date' -or $plan.needs_elevation) {
        throw 'The pinned same-version update cannot be reproduced against this release or install target.'
    }

    # This is a synthetic marker at the default Win32 WebView2 profile path.
    # It is NOT a real Chromium database or a test on a person's Chat history.
    $profile = "$exe.WebView2\EBWebView\Default\Local Storage\leveldb"
    New-Item -ItemType Directory -Path $profile -Force | Out-Null
    $marker = Join-Path $profile 'nex-updater-probe.json'
    $control = Join-Path $env:APPDATA 'nex-updater-control.txt'
    Set-Content -LiteralPath $marker -Value '{"syntheticChat":"nex-updater-probe"}'
    Set-Content -LiteralPath $control -Value 'outside the installation'
    $before = (Get-FileHash -LiteralPath $control -Algorithm SHA256).Hash

    Write-Host (Invoke-Nex $updateExe @('--update','--force','--foreground') 240)
    $logFiles = @(Get-ChildItem -LiteralPath $cache -Filter updater.log -File -Recurse)
    if ($logFiles.Count -ne 1) { throw 'Expected a single real updater log.' }
    $log = Get-Content -LiteralPath $logFiles[0].FullName -Raw
    if ($log -notmatch 'forced: reinstalling 3\.5\.2 over installed 3\.5\.2' -or
        $log -notmatch 'moving the current install aside' -or
        $log -notmatch 'update complete: 3\.5\.2' -or
        $log -match 'could not remove backup' -or
        (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $manifest.artifacts.core_exe.sha256) {
        throw 'The built-in updater did not complete the pinned backup/install/cleanup sequence.'
    }
    $backupDir = Join-Path $cache 'backups'
    if (@(Get-ChildItem -LiteralPath $backupDir -Force -ErrorAction SilentlyContinue).Count -ne 0) {
        throw 'The original backup still exists; cleanup did not complete.'
    }
    if ($before -ne (Get-FileHash -LiteralPath $control -Algorithm SHA256).Hash) {
        throw 'The out-of-install control marker changed.'
    }

    $lost = -not (Test-Path -LiteralPath $marker)
    $summary = "Published v$version updater, forced same-version reinstall: synthetic default-profile marker removed = $lost; outside-install control unchanged. This is not the GPUI transition and does not verify real Chat data."
    Write-Host $summary
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value $summary
} finally {
    if (Test-Path -LiteralPath $exe) {
        try { Invoke-Nex $exe @('--quit', '--foreground') 25 | Out-Null }
        catch { Write-Warning 'Could not stop the disposable runtime before runner teardown.' }
    }
}
