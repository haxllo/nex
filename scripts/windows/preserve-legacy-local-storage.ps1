# Candidate installer handoff, not called by the public installer yet.
# This handles the default v3.5.2 per-user layout only. Never run elevated.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$InstallerPath,
    [Parameter(Mandatory)] [string]$InstallRoot
)

$ErrorActionPreference = 'Stop'
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Legacy storage preservation is only supported in the unelevated user context.'
}

Import-Module (Join-Path $PSScriptRoot 'legacy-local-storage.psm1') -Force
Save-NexLegacyLocalStorage -InstallerPath $InstallerPath -InstallRoot $InstallRoot
