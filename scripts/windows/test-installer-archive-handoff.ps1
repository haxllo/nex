[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$ProbeExecutable,
    [Parameter(Mandatory)] [string]$CandidateSetup,
    [Parameter(Mandatory)] [string]$CandidateManifest,
    [string]$OfflineUpdater
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'This test runs only on disposable GitHub-hosted Windows.'
}
$driver = Join-Path $PSScriptRoot 'test-recover-legacy-chat.ps1'
$admin = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $admin.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'The hosted runner must be able to create a disposable standard-user profile.'
}

# Do not bypass the archive entry point's real token check. Give the
# disposable runner a temporary standard account and isolate its test tree.
$tag = [guid]::NewGuid().ToString('N').Substring(0,12)
$name = "Nexa$tag"
$base = Join-Path $env:PUBLIC "Documents\NexArchive-$tag"
$pw = ConvertTo-SecureString ("T9!" + [guid]::NewGuid().ToString('N')) -AsPlainText -Force
$account = $null
$probe = (Resolve-Path -LiteralPath $ProbeExecutable).Path
function Invoke-StorageProbe([string]$Mode, [string]$Directory) {
    $info = [System.Diagnostics.ProcessStartInfo]::new($probe)
    $info.UseShellExecute = $false
    $info.Environment['RUNNER_TEMP'] = $base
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
try {
    $account = New-LocalUser -Name $name -Password $pw -Description 'Disposable Nex archive CI fixture'
    Add-LocalGroupMember -SID ([Security.Principal.SecurityIdentifier]::new('S-1-5-32-545')) -Member $account
    # A credential launch alone may leave Windows shell folders uninitialized.
    # Use the real Windows profile service before launching the standard user.
    Add-Type -TypeDefinition @"
using System.Runtime.InteropServices;
using System.Text;
public static class NexArchiveFixtureProfile {
    [DllImport("userenv.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    public static extern int CreateProfile(string sid, string userName, StringBuilder profilePath, uint size);
}
"@
    $profileBuffer = [Text.StringBuilder]::new(260)
    $hr = [NexArchiveFixtureProfile]::CreateProfile($account.SID.Value, $name, $profileBuffer, $profileBuffer.Capacity)
    if ($hr -ne 0 -or $profileBuffer.Length -eq 0) {
        throw ('Could not prepare disposable Windows profile (HRESULT 0x{0:X8}).' -f $hr)
    }
    $profilePath = $profileBuffer.ToString()
    New-Item -ItemType Directory -Path $base | Out-Null
    & icacls $base /grant ("*" + $account.SID.Value + ':(OI)(CI)M') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Could not authorize the fixture account for its own test tree.' }
    Copy-Item -LiteralPath $driver -Destination (Join-Path $base 'driver.ps1')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Destination $base
    # WebView2 launches on the hosted runner desktop. The standard-user
    # child gets only a closed synthetic LevelDB and performs the real Setup.
    $seedProfile = Join-Path $base 'seed-profile'
    Invoke-StorageProbe 'seed' $seedProfile
    Invoke-StorageProbe 'verify' $seedProfile
    $seedDb = Join-Path $seedProfile 'EBWebView\Default\Local Storage\leveldb'
    if (-not (Test-Path -LiteralPath (Join-Path $seedDb 'CURRENT') -PathType Leaf)) {
        throw 'The seed missed the expected WebView2 database layout.'
    }
    Write-Host 'Seeded and verified the exact synthetic transcript on the runner desktop.'
    Copy-Item -LiteralPath $CandidateSetup -Destination (Join-Path $base 'candidate.exe')
    Copy-Item -LiteralPath $CandidateManifest -Destination (Join-Path $base 'manifest.json')
    if ($OfflineUpdater) { Copy-Item -LiteralPath $OfflineUpdater -Destination (Join-Path $base 'offline-updater.exe') }
    $entry = Join-Path $base 'entry.ps1'
    @'
param([Parameter(Mandatory)][string]$ExpectedSid, [Parameter(Mandatory)][string]$ProfilePath)
$ErrorActionPreference = 'Stop'
$env:GITHUB_ACTIONS = 'true'
$env:RUNNER_ENVIRONMENT = 'github-hosted'
$env:RUNNER_OS = 'Windows'
$env:GITHUB_REPOSITORY = 'haxllo/nex'
$env:RUNNER_TEMP = $PSScriptRoot
try {
    Start-Transcript -Path (Join-Path $PSScriptRoot 'result.log') | Out-Null
    try {
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if ($identity.User.Value -ne $ExpectedSid -or
            $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'Expected only the disposable standard-user identity.'
        }
        $env:USERPROFILE = $ProfilePath
        $env:LOCALAPPDATA = Join-Path $ProfilePath 'AppData\Local'
        $env:APPDATA = Join-Path $ProfilePath 'AppData\Roaming'
        New-Item -ItemType Directory -Path $env:LOCALAPPDATA,$env:APPDATA -Force | Out-Null
        $actualLocal = [Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
        $actualRoaming = [Environment]::GetFolderPath([Environment+SpecialFolder]::ApplicationData)
        if ($actualLocal -ne $env:LOCALAPPDATA -or $actualRoaming -ne $env:APPDATA) {
            throw 'Windows did not resolve the disposable profile shell folders.'
        }
        $env:NEX_ARCHIVE_FIXTURE_SID = $ExpectedSid
        Write-Host 'Verified Windows shell folders for the disposable standard user.'
        $fixtureArgs = @{}
        $offlineUpdater = Join-Path $PSScriptRoot 'offline-updater.exe'
        if (Test-Path -LiteralPath $offlineUpdater -PathType Leaf) { $fixtureArgs.OfflineUpdater = $offlineUpdater }
        & (Join-Path $PSScriptRoot 'driver.ps1') @fixtureArgs -CandidateSeedDb (Join-Path $PSScriptRoot 'seed-profile\EBWebView\Default\Local Storage\leveldb') -CandidateRecoveryProfile (Join-Path $PSScriptRoot 'recovered-profile') -CandidateSetup (Join-Path $PSScriptRoot 'candidate.exe') -CandidateManifest (Join-Path $PSScriptRoot 'manifest.json')
    } finally { Stop-Transcript | Out-Null }
} catch {
    Add-Content -LiteralPath (Join-Path $PSScriptRoot 'result.log') -Value $_.ToString()
    exit 1
}
'@ | Set-Content -LiteralPath $entry
    $cred = [pscredential]::new("$env:COMPUTERNAME\$name", $pw)
    $process = Start-Process -FilePath (Get-Command pwsh).Source -Credential $cred -LoadUserProfile -WorkingDirectory $base -ArgumentList '-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',('"{0}"' -f $entry),'-ExpectedSid',$account.SID.Value,'-ProfilePath',('"{0}"' -f $profilePath) -PassThru
    try {
        if (-not $process.WaitForExit(300000)) { $process.Kill($true); throw 'Standard-user fixture timed out.' }
        $result = Join-Path $base 'result.log'
        if (Test-Path -LiteralPath $result) { Get-Content -LiteralPath $result | Write-Host }
        if ($process.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $result) -or
            (Get-Content -LiteralPath $result -Raw) -notmatch 'Unpublished GPUI installer confirmed preservation before install') {
            throw "Standard-user installer handoff test failed (exit $($process.ExitCode))."
        }
    } finally { $process.Dispose() }
    Invoke-StorageProbe 'verify' (Join-Path $base 'recovered-profile')
    if ($OfflineUpdater) {
        Write-Host 'Recovered the exact synthetic Chat transcript after the v3.5.2 updater performed its own backup cleanup.'
    } else {
        Write-Host 'Recovered the exact synthetic Chat transcript from the installer archive after removing the fixture updater backup.'
    }
} finally {
    if ($null -ne $account) {
        $sid = $account.SID.Value
        Get-CimInstance Win32_UserProfile -Filter "SID='$sid'" -ErrorAction SilentlyContinue |
            Where-Object { $_.SID -eq $sid -and -not $_.Loaded } |
            Remove-CimInstance -ErrorAction SilentlyContinue
        Remove-LocalUser -SID $account.SID -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $base) { Remove-Item -LiteralPath $base -Recurse -Force -ErrorAction SilentlyContinue }
}
