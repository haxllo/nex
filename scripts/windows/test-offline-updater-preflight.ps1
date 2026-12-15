[CmdletBinding()]
param([Parameter(Mandatory)] [string]$Updater)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:GITHUB_REPOSITORY -ne 'haxllo/nex') {
    throw 'Only run on a disposable Windows GitHub runner.'
}
if (Get-Process NexUIProcess,NexHelper,NexIndexerProcess -ErrorAction SilentlyContinue) {
    throw 'The disposable runner must start without any Nex processes.'
}
$exe = (Resolve-Path -LiteralPath $Updater).Path
$root = Join-Path $env:RUNNER_TEMP ("nex-offline-preflight-" + [guid]::NewGuid().ToString('N'))
$env:LOCALAPPDATA = Join-Path $root 'local'
$env:APPDATA = Join-Path $root 'roaming'
$env:NEX_OFFLINE_UPDATER_FIXTURE = Join-Path $root 'assets'
$env:NEX_SUPPRESS_STDIO = '0'
$cache = Join-Path $env:LOCALAPPDATA 'Nex\updates'
$target = Join-Path $env:LOCALAPPDATA 'Programs\Nex'
$control = Join-Path $target 'preflight-control.txt'
New-Item -ItemType Directory -Path $target,$env:APPDATA,$env:NEX_OFFLINE_UPDATER_FIXTURE -Force | Out-Null
Set-Content -LiteralPath $control -Value 'preflight must never move this install'
$expected = (Get-FileHash -LiteralPath $control).Hash
Set-Content -LiteralPath (Join-Path $env:NEX_OFFLINE_UPDATER_FIXTURE 'setup.exe') -Value 'not an installer'
@{
    artifact = 'nex-3.5.3-windows-x64'
    version = '3.5.3'
    channel = 'stable'
    artifacts = @{ setup = @{ sha256 = ('0' * 64) } }
} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $env:NEX_OFFLINE_UPDATER_FIXTURE 'manifest.json')

# Copy outside the Cargo bin tree. The fixture must hit the disposable
# default install root, never infer a target from a build directory.
$copy = Join-Path $root 'NexUIProcess.exe'
Copy-Item -LiteralPath $exe -Destination $copy
$stdout = Join-Path $root 'updater.stdout.log'
$stderr = Join-Path $root 'updater.stderr.log'
$p = Start-Process -FilePath $copy -ArgumentList '--update','--foreground' -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
try {
    if (-not $p.WaitForExit(45000)) { $p.Kill($true); throw 'The offline preflight hung.' }
    if ($p.ExitCode -eq 0) { throw 'Invalid installer checksum was accepted.' }
} finally { $p.Dispose() }
$output = (@($stderr, $stdout) | ForEach-Object { Get-Content -LiteralPath $_ -Raw }) -join "`n"
if ($output -notmatch 'installer checksum mismatch: manifest says 0{64}, file is [0-9a-f]{64}') {
    Write-Host $output
    throw 'The updater did not report the expected exact checksum rejection.'
}
$logs = @(Get-ChildItem -LiteralPath $cache -Filter updater.log -Recurse -File)
if ($logs.Count -ne 1) { throw 'Expected a single updater log.' }
$log = Get-Content -LiteralPath $logs[0].FullName -Raw
if ($log -notmatch ('target=' + [regex]::Escape($target) + ' version=3\.5\.3') -or
    $log -notmatch '\[2/5\] verifying manifest and installer' -or
    $log -match '\[3/5\]' -or
    (Get-FileHash -LiteralPath $control).Hash -ne $expected) {
    throw 'The preserved legacy preflight did not stop before changing the synthetic install.'
}
Write-Host 'Pinned v3.5.2 offline fixture accepted the local manifest and rejected mismatched installer bytes before stopping Nex or moving files.'
