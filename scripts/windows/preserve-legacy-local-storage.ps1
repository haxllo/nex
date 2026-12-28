# Candidate installer handoff, not called by the public installer yet.
# This handles the default v3.5.2 per-user layout only. Never run elevated.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$InstallerPath,
    [Parameter(Mandatory)] [string]$InstallRoot,
    [switch]$RequireArchive
)

$ErrorActionPreference = 'Stop'
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Legacy storage preservation is only supported in the unelevated user context.'
}

Import-Module (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Force
$result = Save-NexLegacyLocalStorage -InstallerPath $InstallerPath -InstallRoot $InstallRoot
if ($RequireArchive -and $result.Status -ne 'Archived') {
    throw 'No default legacy store was archived; refusing this test installation.'
}
$result
