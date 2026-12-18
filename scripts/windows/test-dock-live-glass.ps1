[CmdletBinding()]
param([Parameter(Mandatory)][string]$Executable, [switch]$BelowWindow)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'This smoke test is for the disposable Windows Actions runner only.'
}
$exe = (Resolve-Path -LiteralPath $Executable).Path
$root = Join-Path $env:RUNNER_TEMP ('dock-optical-' + [guid]::NewGuid().ToString('N'))
$ready = Join-Path $root 'fixture.txt'
$profile = Join-Path $root 'Nex'
$log = Join-Path $profile 'logs/nex.log'
$fixtureScript = (Resolve-Path -LiteralPath '.github/scripts/dock-capture-fixture.ps1').Path
$fixture = $null
$nex = $null
New-Item -ItemType Directory -Path $profile -Force | Out-Null
@'
version = 29
dock_enabled = true
dock_auto_hide = false
dock_glass_display_capture = true
panel_background = "glass"
'@ | Set-Content -LiteralPath (Join-Path $profile 'config.toml') -Encoding utf8
try {
    $placement = if ($BelowWindow) { '-LeaveDockClear' } else { '-Maximized' }
    $fixture = Start-Process powershell.exe -ArgumentList ('-NoProfile -STA -File "{0}" -ReadyFile "{1}" {2}' -f $fixtureScript, $ready, $placement) -PassThru
    for ($i = 0; $i -lt 40 -and !(Test-Path -LiteralPath $ready); $i++) {
        if ($fixture.HasExited) { throw 'Generated source exited before showing' }
        Start-Sleep -Milliseconds 250
    }
    if (!(Test-Path -LiteralPath $ready)) { throw 'Generated source did not show' }

    $info = [System.Diagnostics.ProcessStartInfo]::new($exe)
    $info.UseShellExecute = $false
    # Normal launches detach a second UI process and exit with 0.
    $info.ArgumentList.Add('--foreground')
    $info.WorkingDirectory = Split-Path -Parent $exe
    $info.Environment['APPDATA'] = $root
    $info.Environment['NEX_SKIP_STARTUP_SYNC'] = '1'
    # Comparison keeps Explorer visible on this disposable runner. Only the
    # persisted Dock preference above authorizes display capture.
    $info.Environment['NEX_APPBAR_DOCK_PREVIEW'] = '1'
    [void]$info.Environment.Remove('NEX_GPUI_DOCK_MATERIALS')
    [void]$info.Environment.Remove('NEX_GPUI_LAUNCHER_MATERIALS')
    [void]$info.Environment.Remove('NEX_GPUI_APPBAR_POPOVER_GLASS')
    $nex = [System.Diagnostics.Process]::Start($info)
    if ($null -eq $nex) { throw 'Could not launch the packaged executable' }

    $deadline = [Diagnostics.Stopwatch]::StartNew()
    $shell = New-Object -ComObject WScript.Shell
    $lastFocus = -10000
    while ($deadline.Elapsed.TotalSeconds -lt 35) {
        if ($nex.HasExited) { throw "Packaged Nex exited early ($($nex.ExitCode))" }
        if ($fixture.HasExited) { throw 'Generated source closed during smoke test' }
        if ($deadline.ElapsedMilliseconds - $lastFocus -gt 3000) {
            [void]$shell.AppActivate($fixture.Id)
            $lastFocus = $deadline.ElapsedMilliseconds
        }
        if (Test-Path -LiteralPath $log) {
            $line = Get-Content -LiteralPath $log -Tail 120 |
                Where-Object { $_ -match 'Dock live Glass presented .*source=display-backdrop cursor=off' } |
                Select-Object -Last 1
            if ($line) {
                Write-Host "NEX_DOCK_PACKAGED_LIVE_PRESENTED scene=$placement $line"
                return
            }
        }
        Start-Sleep -Milliseconds 250
    }
    throw 'Packaged Dock did not confirm live Glass within 35 seconds'
} finally {
    if (Test-Path -LiteralPath $log) {
        Get-Content -LiteralPath $log -Tail 160 |
          Select-String -Pattern 'Dock material=glass face=|Dock optical surface unavailable|Dock live Glass presented|Dock plan' |
          Select-Object -Last 12 | ForEach-Object { Write-Host $_.Line }
    }
    if ($null -ne $nex) {
        if (!$nex.HasExited) { $nex.Kill($true); [void]$nex.WaitForExit(5000) }
        $nex.Dispose()
    }
    if ($null -ne $fixture -and !$fixture.HasExited) {
        Stop-Process -Id $fixture.Id -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
}
