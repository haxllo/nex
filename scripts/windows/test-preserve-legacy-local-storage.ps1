$ErrorActionPreference = 'Stop'

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'Only run this fixture on a disposable Windows GitHub runner.'
}

# Test the storage function against fixtures; the installer entry point
# separately refuses elevation, including on hosted runners.
Import-Module (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Force
$root = Join-Path $env:RUNNER_TEMP ("nex-archive-fixture-" + [guid]::NewGuid().ToString('N'))
$env:LOCALAPPDATA = Join-Path $root 'local'
$install = Join-Path $root 'installed'
$cache = Join-Path $env:LOCALAPPDATA 'Nex\updates'
$stamp = '20261215-210000'
$work = Join-Path $cache "nex-3.5.3-windows-x64-update-$stamp"
$setup = Join-Path $work 'setup.exe'
$backup = Join-Path $cache "backups\nex-backup-$stamp"
$log = Join-Path $work 'updater.log'
$profile = Join-Path $backup 'bin\NexUIProcess.exe.WebView2\EBWebView\Default'
$db = Join-Path $profile 'Local Storage\leveldb'
$archive = Join-Path $env:LOCALAPPDATA "Nex\legacy-local-storage\$stamp"
New-Item -ItemType Directory -Path $work,$db | Out-Null
Set-Content -LiteralPath $setup -Value 'fixture, not an executable'

function Set-TransactionLog([string]$Target) {
    Set-Content -LiteralPath $log -Value @(
        "2026-12-15 21:00:00 channel=stable target=$Target version=3.5.3 source=hkcu elevate=false",
        "2026-12-15 21:00:00 [3/5] backup at $backup",
        '2026-12-15 21:00:00 [4/5] running the installer'
    )
}

function Assert-Rejected([scriptblock]$Action, [string]$Needle) {
    try { & $Action | Out-Null }
    catch {
        if ($_.Exception.Message -notlike "*$Needle*") { throw }
        return
    }
    throw "Expected rejection: $Needle"
}

Set-Content -LiteralPath (Join-Path $db 'CURRENT') -Value 'MANIFEST-000001'
Set-Content -LiteralPath (Join-Path $db 'MANIFEST-000001') -Value 'synthetic manifest'
Set-Content -LiteralPath (Join-Path $db '000002.log') -Value 'synthetic Local Storage bytes'
Set-Content -LiteralPath (Join-Path $db 'LOCK') -Value ''
Set-Content -LiteralPath (Join-Path $profile 'Cookies') -Value 'must never be archived'
$original = (Get-FileHash -LiteralPath (Join-Path $db '000002.log')).Hash

Set-TransactionLog (Join-Path $root 'wrong-install')
Assert-Rejected { Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install } 'does not match'
Set-TransactionLog $install
Set-Content -LiteralPath (Join-Path $db 'CURRENT') -Value '../outside'
Assert-Rejected { Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install } 'manifest is missing or invalid'
Set-Content -LiteralPath (Join-Path $db 'CURRENT') -Value 'MANIFEST-000001'
$outside = Join-Path $root 'outside'
New-Item -ItemType Directory -Path $outside | Out-Null
$link = Join-Path $db 'unexpected-link'
New-Item -ItemType Junction -Path $link -Target $outside | Out-Null
Assert-Rejected { Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install } 'reparse point'
[IO.Directory]::Delete($link)
if (Test-Path -LiteralPath $archive) { throw 'A failed attempt published an archive.' }

$result = Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install
if ($result.Status -ne 'Archived' -or $result.FileCount -ne 3) { throw 'Wrong archive result.' }
Assert-Rejected { Save-NexLegacyLocalStorage -InstallerPath $setup -InstallRoot $install } 'already exists'
Remove-Item -LiteralPath $backup -Recurse -Force
$names = @(Get-ChildItem -LiteralPath $archive -Force | Sort-Object Name | ForEach-Object Name)
if (($names -join ',') -ne '000002.log,CURRENT,MANIFEST-000001') {
    throw 'The archive contains files other than the selected database files.'
}
if ((Get-FileHash -LiteralPath (Join-Path $archive '000002.log')).Hash -ne $original) {
    throw 'Archived bytes did not survive removal of the updater backup.'
}
Write-Host 'Preservation fixture passed: matched backup only, copied bytes survive cleanup, cookies and locks excluded.'
