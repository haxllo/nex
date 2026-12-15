[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$ProbeExecutable,
    [Parameter(Mandatory)] [string]$CandidateSetup,
    [Parameter(Mandatory)] [string]$CandidateManifest
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'This test runs only on disposable GitHub-hosted Windows.'
}
$driver = Join-Path $PSScriptRoot 'test-recover-legacy-chat.ps1'
$admin = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $admin.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    & $driver @PSBoundParameters
    return
}

# Do not bypass the archive entry point's real token check. Give the
# disposable runner a temporary standard account and isolate its test tree.
$tag = [guid]::NewGuid().ToString('N').Substring(0,12)
$name = "Nexa$tag"
$base = Join-Path $env:PUBLIC "Documents\NexArchive-$tag"
$pw = ConvertTo-SecureString ("T9!" + [guid]::NewGuid().ToString('N')) -AsPlainText -Force
$account = $null
try {
    $account = New-LocalUser -Name $name -Password $pw -Description 'Disposable Nex archive CI fixture'
    Add-LocalGroupMember -SID ([Security.Principal.SecurityIdentifier]::new('S-1-5-32-545')) -Member $account
    New-Item -ItemType Directory -Path $base | Out-Null
    & icacls $base /grant ("*" + $account.SID.Value + ':(OI)(CI)M') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Could not authorize the fixture account for its own test tree.' }
    Copy-Item -LiteralPath $driver -Destination (Join-Path $base 'driver.ps1')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Destination $base
    Copy-Item -LiteralPath $ProbeExecutable -Destination (Join-Path $base 'probe.exe')
    Copy-Item -LiteralPath $CandidateSetup -Destination (Join-Path $base 'candidate.exe')
    Copy-Item -LiteralPath $CandidateManifest -Destination (Join-Path $base 'manifest.json')
    $entry = Join-Path $base 'entry.ps1'
    @'
$ErrorActionPreference = 'Stop'
$env:GITHUB_ACTIONS = 'true'
$env:RUNNER_ENVIRONMENT = 'github-hosted'
$env:RUNNER_OS = 'Windows'
$env:GITHUB_REPOSITORY = 'haxllo/nex'
$env:RUNNER_TEMP = $PSScriptRoot
try {
    Start-Transcript -Path (Join-Path $PSScriptRoot 'result.log') | Out-Null
    try {
        & (Join-Path $PSScriptRoot 'driver.ps1') -ProbeExecutable (Join-Path $PSScriptRoot 'probe.exe') -CandidateSetup (Join-Path $PSScriptRoot 'candidate.exe') -CandidateManifest (Join-Path $PSScriptRoot 'manifest.json')
    } finally { Stop-Transcript | Out-Null }
} catch {
    Add-Content -LiteralPath (Join-Path $PSScriptRoot 'result.log') -Value $_.ToString()
    exit 1
}
'@ | Set-Content -LiteralPath $entry
    $cred = [pscredential]::new("$env:COMPUTERNAME\$name", $pw)
    $process = Start-Process -FilePath (Get-Command pwsh).Source -Credential $cred -LoadUserProfile -WorkingDirectory $base -ArgumentList '-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',('"{0}"' -f $entry) -PassThru
    try {
        if (-not $process.WaitForExit(300000)) { $process.Kill($true); throw 'Standard-user fixture timed out.' }
        $result = Join-Path $base 'result.log'
        if (Test-Path -LiteralPath $result) { Get-Content -LiteralPath $result | Write-Host }
        if ($process.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $result) -or
            (Get-Content -LiteralPath $result -Raw) -notmatch 'Unpublished GPUI installer confirmed preservation before install') {
            throw "Standard-user installer handoff test failed (exit $($process.ExitCode))."
        }
    } finally { $process.Dispose() }
} finally {
    if ($null -ne $account) { Remove-LocalUser -SID $account.SID -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $base) { Remove-Item -LiteralPath $base -Recurse -Force -ErrorAction SilentlyContinue }
}
