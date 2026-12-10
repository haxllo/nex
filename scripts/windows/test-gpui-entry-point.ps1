[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Executable
)

$ErrorActionPreference = 'Stop'
$exePath = (Resolve-Path -LiteralPath $Executable).Path
$startInfo = [System.Diagnostics.ProcessStartInfo]::new($exePath)
$startInfo.UseShellExecute = $false
$startInfo.RedirectStandardError = $true
$startInfo.ArgumentList.Add('--help')
$startInfo.Environment['NEX_SUPPRESS_STDIO'] = '0'

# --help exits from the real argument parser before initializing the runtime.
# This proves the feature-enabled binary loads and reaches its entry point.
# It is not an interactive GPUI, rendering, or performance check.
$process = [System.Diagnostics.Process]::Start($startInfo)
if ($null -eq $process) {
    throw "Could not start $exePath."
}

try {
    $stderr = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(15000)) {
        $process.Kill($true)
        throw "The GPUI-enabled executable did not exit within 15 seconds."
    }
    if (-not $stderr.Wait(5000)) {
        throw "The GPUI-enabled executable did not close its stderr stream."
    }

    $diagnostic = $stderr.GetAwaiter().GetResult()
    if ($process.ExitCode -ne 2 -or $diagnostic -notmatch '(?m)^\[nex\] usage: nex ') {
        throw "Expected the CLI help diagnostic and exit 2, got exit $($process.ExitCode): $diagnostic"
    }

    Write-Host 'GPUI-enabled NexUIProcess reached its CLI entry point successfully.'
} finally {
    $process.Dispose()
}
