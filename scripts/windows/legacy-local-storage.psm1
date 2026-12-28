function Get-LocalPath([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    if ($full -notmatch '^[A-Za-z]:\\' -or $full.Substring(2).Contains(':')) {
        throw 'Expected a local path without a stream suffix.'
    }
    return $full.TrimEnd('\')
}

function Assert-PlainPath([string]$Path) {
    $current = $Path
    while ($current) {
        if (Test-Path -LiteralPath $current) {
            $item = Get-Item -LiteralPath $current -Force
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw 'A legacy storage path contains a reparse point.'
            }
        }
        $current = [IO.Path]::GetDirectoryName($current)
    }
}

function Get-LegacyFileDigest([string]$Path) {
    # Setup launches Windows PowerShell in a clean profile where
    # the Utility module may not be discoverable. Use its installed .NET.
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            return [BitConverter]::ToString($sha.ComputeHash($stream))
        } finally {
            $sha.Dispose()
        }
    } finally {
        $stream.Dispose()
    }
}

function Save-NexLegacyLocalStorage {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)] [string]$InstallerPath,
        [Parameter(Mandatory)] [string]$InstallRoot
    )
    $ErrorActionPreference = 'Stop'
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) { throw 'Missing LOCALAPPDATA.' }
    $local = Get-LocalPath $env:LOCALAPPDATA
    $install = Get-LocalPath $InstallRoot
    $setup = Get-LocalPath $InstallerPath
    $cache = Join-Path $local 'Nex\updates'
    $work = [IO.Path]::GetDirectoryName($setup)
    $stampPattern = '^[0-9]{8}-[0-9]{6}$'
    $match = [regex]::Match([IO.Path]::GetFileName($work), '^nex-[0-9]+\.[0-9]+\.[0-9]+-windows-x64-update-(?<stamp>[0-9]{8}-[0-9]{6})$')
    if ([IO.Path]::GetFileName($setup) -ine 'setup.exe' -or
        [IO.Path]::GetDirectoryName($work) -ine $cache -or -not $match.Success) {
        throw 'Missing the original updater work directory.'
    }
    $stamp = $match.Groups['stamp'].Value
    if ($stamp -notmatch $stampPattern) { throw 'Invalid updater stamp.' }
    $backup = Join-Path $cache "backups\nex-backup-$stamp"
    $log = Join-Path $work 'updater.log'
    Assert-PlainPath $setup
    Assert-PlainPath $log
    Assert-PlainPath $backup
    if (-not (Test-Path -LiteralPath $setup -PathType Leaf) -or
        -not (Test-Path -LiteralPath $log -PathType Leaf) -or
        -not (Test-Path -LiteralPath $backup -PathType Container)) {
        throw 'The updater transaction is incomplete.'
    }
    if ((Get-Item -LiteralPath $log).Length -gt 65536) { throw 'Unexpected updater log size.' }
    $lines = @(Get-Content -LiteralPath $log)
    $what = @($lines | Where-Object { $_ -match '^\S+ \S+ channel=stable target=.+ version=[0-9.]+ source=\S+ elevate=false$' })
    $reportedBackup = @($lines | Where-Object { $_ -match '^\S+ \S+ \[3/5\] backup at ' })
    if ($what.Count -ne 1 -or $reportedBackup.Count -ne 1 -or
        $what[0] -notmatch (' channel=stable target=' + [regex]::Escape($install) + '\\? version=') -or
        $reportedBackup[0] -notmatch (' \[3/5\] backup at ' + [regex]::Escape($backup) + '\\?$') -or
        $lines[-1] -notmatch '^\S+ \S+ \[4/5\] running the installer$') {
        throw 'The updater log does not match the active per-user transaction.'
    }

    $db = Join-Path $backup 'bin\NexUIProcess.exe.WebView2\EBWebView\Default\Local Storage\leveldb'
    Assert-PlainPath $db
    if (-not (Test-Path -LiteralPath $db -PathType Container)) {
        [pscustomobject]@{ Status = 'NoDefaultStore'; FileCount = 0 }
        return
    }

    # No cache, cookies, credentials database, other profiles, or browser binaries.
    $entries = @(Get-ChildItem -LiteralPath $db -Force)
    if ($entries.Count -gt 512) { throw 'Too many legacy storage files.' }
    foreach ($entry in $entries) {
        if ($entry.PSIsContainer -or ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Unexpected directory or reparse point in the Local Storage database.'
        }
        if ($entry.Name -cnotmatch '^(CURRENT|LOCK|LOG(\.old)?|MANIFEST-[0-9]+|[0-9]+\.(log|ldb|sst|dbtmp))$') {
            throw 'Unexpected file in the Local Storage database.'
        }
    }
    $files = @($entries | Where-Object { $_.Name -cmatch '^(CURRENT|MANIFEST-[0-9]+|[0-9]+\.(log|ldb|sst))$' })
    $current = Join-Path $db 'CURRENT'
    if (-not (Test-Path -LiteralPath $current -PathType Leaf) -or
        (Get-Item -LiteralPath $current).Length -gt 64) { throw 'Invalid Local Storage CURRENT file.' }
    $manifest = [IO.File]::ReadAllText($current).Trim()
    if ($manifest -cnotmatch '^MANIFEST-[0-9]+$' -or $manifest -cnotin $files.Name) {
        throw 'Local Storage manifest is missing or invalid.'
    }
    if (($files | Measure-Object -Property Length -Sum).Sum -gt 128MB) {
        throw 'Legacy Local Storage exceeds the archive limit.'
    }

    $archiveRoot = Join-Path $local 'Nex\legacy-local-storage'
    if ($archiveRoot -ieq $install -or $archiveRoot.StartsWith("$install\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'The archive destination is inside the install root.'
    }
    $destination = Join-Path $archiveRoot $stamp
    Assert-PlainPath $destination
    if (Test-Path -LiteralPath $destination) { throw 'An archive for this update already exists.' }
    $staging = Join-Path $archiveRoot ("pending-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $staging | Out-Null
    try {
        foreach ($file in $files) {
            $copy = Join-Path $staging $file.Name
            $before = (Get-LegacyFileDigest $file.FullName)
            Copy-Item -LiteralPath $file.FullName -Destination $copy -ErrorAction Stop
            if ($before -ne (Get-LegacyFileDigest $copy) -or
                $before -ne (Get-LegacyFileDigest $file.FullName)) {
                throw 'Legacy storage changed during the archive copy.'
            }
        }
        [IO.Directory]::Move($staging, $destination)
    } finally {
        if (Test-Path -LiteralPath $staging) { Remove-Item -LiteralPath $staging -Recurse -Force }
    }
    [pscustomobject]@{ Status = 'Archived'; FileCount = $files.Count }
}

Export-ModuleMember -Function Save-NexLegacyLocalStorage
