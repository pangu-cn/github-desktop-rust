[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ZipPath,
    [string]$ChecksumFile = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$ZipPath = [System.IO.Path]::GetFullPath($ZipPath)
if (-not (Test-Path -LiteralPath $ZipPath -PathType Leaf)) {
    throw "Zip not found: $ZipPath"
}

$requireChecksum = -not [string]::IsNullOrWhiteSpace($ChecksumFile)
if (-not $requireChecksum) {
    $adjacentChecksum = "$ZipPath.sha256"
    if (Test-Path -LiteralPath $adjacentChecksum -PathType Leaf) {
        $ChecksumFile = $adjacentChecksum
    }
}
if (-not [string]::IsNullOrWhiteSpace($ChecksumFile)) {
    $ChecksumFile = [System.IO.Path]::GetFullPath($ChecksumFile)
    if (-not (Test-Path -LiteralPath $ChecksumFile -PathType Leaf)) {
        throw "Checksum file not found: $ChecksumFile"
    }
    $line = ([System.IO.File]::ReadAllLines($ChecksumFile) | Select-Object -First 1).Trim()
    $match = [regex]::Match($line, '^([0-9a-fA-F]{64})\s+\*?(.+)$')
    if (-not $match.Success) {
        throw "Malformed checksum line in $ChecksumFile"
    }
    $expectedHash = $match.Groups[1].Value.ToLowerInvariant()
    $expectedName = $match.Groups[2].Value.Trim()
    if ($expectedName -ne [System.IO.Path]::GetFileName($ZipPath)) {
        throw "Checksum file names '$expectedName', not '$([System.IO.Path]::GetFileName($ZipPath))'."
    }
    $actualHash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $expectedHash) {
        throw "SHA-256 mismatch: expected $expectedHash, got $actualHash"
    }
    Write-Output "Checksum: OK ($actualHash)"
} else {
    Write-Output 'Checksum: SKIPPED (no .sha256 file found beside the zip)'
}

$artifactBaseName = [System.IO.Path]::GetFileNameWithoutExtension($ZipPath)
$required = @('ghd-desktop.exe', 'LICENSE', 'README.txt')
$topDirectories = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)
$names = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
try {
    foreach ($entry in $archive.Entries) {
        $name = $entry.FullName.Replace('\', '/')
        if ($name.StartsWith('/') -or $name -match '(^|/)\.\.(/|$)' -or $name.Contains(':')) {
            throw "Unsafe archive entry name: $name"
        }
        $parts = @($name.Split('/'))
        if ($parts.Length -lt 2 -or $parts[0] -ne $artifactBaseName) {
            throw "Archive entry '$name' is not under the expected top-level directory '$artifactBaseName/'."
        }
        [void]$topDirectories.Add($parts[0])
        if ($name.EndsWith('/')) {
            continue
        }
        if (-not $names.Add($name)) {
            throw "Duplicate archive entry: $name"
        }
        if ($entry.Length -le 0) {
            throw "Empty archive entry: $name"
        }
    }
} finally {
    $archive.Dispose()
}
if ($topDirectories.Count -ne 1) {
    throw "Expected exactly one top-level directory, found $($topDirectories.Count)."
}
foreach ($requiredName in $required) {
    if (-not $names.Contains("$artifactBaseName/$requiredName")) {
        throw "Missing required archive entry: $artifactBaseName/$requiredName"
    }
}
Write-Output "Archive entries: $($names.Count) files under $artifactBaseName/"

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("ghd-release-verify-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null
try {
    Expand-Archive -LiteralPath $ZipPath -DestinationPath $tempRoot -Force
    $extractedRoot = Join-Path $tempRoot $artifactBaseName
    $extractedExe = Join-Path $extractedRoot 'ghd-desktop.exe'
    $extractedLicense = Join-Path $extractedRoot 'LICENSE'
    $extractedReadme = Join-Path $extractedRoot 'README.txt'
    foreach ($requiredName in $required) {
        $requiredPath = Join-Path $extractedRoot $requiredName
        if (-not (Test-Path -LiteralPath $requiredPath -PathType Leaf)) {
            throw "Extraction did not produce $requiredPath"
        }
    }

    $exeInfo = Get-Item -LiteralPath $extractedExe
    if ($exeInfo.Length -le 0) {
        throw 'Extracted executable is empty.'
    }
    $stream = [System.IO.File]::OpenRead($extractedExe)
    try {
        $reader = New-Object System.IO.BinaryReader($stream)
        $stream.Position = 0x3c
        $peOffset = $reader.ReadInt32()
        $stream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) {
            throw 'Extracted ghd-desktop.exe is not a PE file.'
        }
        $machine = $reader.ReadUInt16()
        if ($machine -ne 0x8664) {
            throw ('Extracted ghd-desktop.exe is not x86_64 (machine 0x{0:X4}).' -f $machine)
        }
    } finally {
        $stream.Dispose()
    }
    $exeHash = (Get-FileHash -LiteralPath $extractedExe -Algorithm SHA256).Hash.ToLowerInvariant()
    $licenseHash = (Get-FileHash -LiteralPath $extractedLicense -Algorithm SHA256).Hash.ToLowerInvariant()
    $repoLicenseHash = (Get-FileHash -LiteralPath (Join-Path $repoRoot 'LICENSE') -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($licenseHash -ne $repoLicenseHash) {
        throw 'Extracted LICENSE does not match the repository LICENSE.'
    }
    $readmeText = [System.IO.File]::ReadAllText($extractedReadme)
    if ($readmeText.Contains('@VERSION@')) {
        throw 'Extracted README.txt still contains the @VERSION@ placeholder.'
    }
    Write-Output "ghd-desktop.exe: $($exeInfo.Length) bytes, PE machine 0x8664, SHA-256 $exeHash"
    Write-Output 'LICENSE: matches repository LICENSE'
    Write-Output 'README.txt: present and version placeholder replaced'
} finally {
    Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Output "Verified: $ZipPath"
