[CmdletBinding()]
param(
    # Cargo target directory. A relative value is resolved against the repository root.
    # When omitted, CARGO_TARGET_DIR is honored, then <repo>/target is used.
    [string]$TargetDir = '',
    # Optional assertion. It must equal [workspace.package].version in Cargo.toml;
    # packaging never relabels a binary with a different version.
    [string]$Version = '',
    [string]$OutputDirectory = '',
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))

function Get-WorkspaceVersion {
    param([Parameter(Mandatory = $true)][string]$CargoToml)
    $text = [System.IO.File]::ReadAllText($CargoToml)
    $section = [regex]::Match(
        $text,
        '(?ms)^\[workspace\.package\][^\r\n]*\r?\n(.*?)(?=^\[|\z)'
    )
    if (-not $section.Success) {
        throw "Could not find [workspace.package] in $CargoToml"
    }
    $match = [regex]::Match($section.Groups[1].Value, '(?m)^\s*version\s*=\s*"([^"]+)"')
    if (-not $match.Success) {
        throw "Could not find version in [workspace.package] of $CargoToml"
    }
    return $match.Groups[1].Value
}

function Get-PeMachine {
    param([Parameter(Mandatory = $true)][string]$Path)
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $reader = New-Object System.IO.BinaryReader($stream)
        $stream.Position = 0x3c
        $peOffset = $reader.ReadInt32()
        $stream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) {
            throw "Not a PE executable: $Path"
        }
        return $reader.ReadUInt16()
    } finally {
        $stream.Dispose()
    }
}

function Write-DeterministicZip {
    param(
        [Parameter(Mandatory = $true)][string]$StageDirectory,
        [Parameter(Mandatory = $true)][string]$EntryRoot,
        [Parameter(Mandatory = $true)][string]$ZipPath
    )
    Add-Type -AssemblyName System.IO.Compression
    $fixedTimestamp = [System.DateTimeOffset]::new(2020, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
    $stagePrefix = $StageDirectory.TrimEnd('\', '/') + '\'
    $files = @(Get-ChildItem -LiteralPath $StageDirectory -Recurse -File | Sort-Object FullName)
    $zipStream = [System.IO.File]::Open(
        $ZipPath,
        [System.IO.FileMode]::Create,
        [System.IO.FileAccess]::Write,
        [System.IO.FileShare]::None
    )
    try {
        $archive = [System.IO.Compression.ZipArchive]::new(
            $zipStream,
            [System.IO.Compression.ZipArchiveMode]::Create,
            $true,
            [System.Text.Encoding]::UTF8
        )
        try {
            foreach ($file in $files) {
                if (-not $file.FullName.StartsWith($stagePrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                    throw "Staged file escaped the staging directory: $($file.FullName)"
                }
                $relative = $file.FullName.Substring($stagePrefix.Length).Replace('\', '/')
                $entryName = "$EntryRoot/$relative"
                # ZipArchive normalizes timestamps to DOS time. Fixing both order
                # and timestamp removes those sources of byte churn from the archive.
                $entry = $archive.CreateEntry($entryName, [System.IO.Compression.CompressionLevel]::Optimal)
                $entry.LastWriteTime = $fixedTimestamp
                $input = [System.IO.File]::OpenRead($file.FullName)
                $output = $entry.Open()
                try {
                    $input.CopyTo($output)
                } finally {
                    $output.Dispose()
                    $input.Dispose()
                }
            }
        } finally {
            $archive.Dispose()
        }
    } finally {
        $zipStream.Dispose()
    }
}

$cargoVersion = Get-WorkspaceVersion -CargoToml (Join-Path $repoRoot 'Cargo.toml')
if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = $cargoVersion
}
if ($Version -ne $cargoVersion) {
    throw @"
Refusing to label the package '$Version': the workspace version is '$cargoVersion'.
Bump [workspace.package].version in Cargo.toml (and Cargo.lock) before packaging.
"@
}
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$') {
    throw "Unsupported version string for an artifact name: $Version"
}

if ([string]::IsNullOrWhiteSpace($TargetDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $TargetDir = $env:CARGO_TARGET_DIR
    } else {
        $TargetDir = Join-Path $repoRoot 'target'
    }
}
if (-not [System.IO.Path]::IsPathRooted($TargetDir)) {
    $TargetDir = Join-Path $repoRoot $TargetDir
}
$TargetDir = [System.IO.Path]::GetFullPath($TargetDir)

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $repoRoot 'packaging\.artifacts\windows'
} elseif (-not [System.IO.Path]::IsPathRooted($OutputDirectory)) {
    $OutputDirectory = Join-Path $repoRoot $OutputDirectory
}
$OutputDirectory = [System.IO.Path]::GetFullPath($OutputDirectory)

if (-not $SkipBuild) {
    & (Join-Path $PSScriptRoot 'build-release.ps1') -TargetDir $TargetDir
}

$exePath = Join-Path $TargetDir 'release\ghd-desktop.exe'
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    throw "Release executable not found: $exePath. Run build-release.ps1 first or omit -SkipBuild."
}
$machine = Get-PeMachine -Path $exePath
if ($machine -ne 0x8664) {
    throw ('Unsupported PE machine 0x{0:X4}; this script only labels x86_64 (0x8664) artifacts.' -f $machine)
}

New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$artifactBaseName = "Desktop-Rust-$Version-windows-x86_64"
$stageDir = Join-Path $OutputDirectory $artifactBaseName
$zipPath = Join-Path $OutputDirectory "$artifactBaseName.zip"
$checksumPath = "$zipPath.sha256"

if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
Copy-Item -LiteralPath $exePath -Destination (Join-Path $stageDir 'ghd-desktop.exe')
Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination (Join-Path $stageDir 'LICENSE')

$readmeTemplate = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot 'README.txt'))
$readmeText = $readmeTemplate.Replace('@VERSION@', $Version)
[System.IO.File]::WriteAllText((Join-Path $stageDir 'README.txt'), $readmeText, $utf8NoBom)

if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}
if (Test-Path -LiteralPath $checksumPath) {
    Remove-Item -LiteralPath $checksumPath -Force
}
Write-DeterministicZip -StageDirectory $stageDir -EntryRoot $artifactBaseName -ZipPath $zipPath

$zipHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText($checksumPath, "$zipHash  $artifactBaseName.zip`n", $utf8NoBom)

& (Join-Path $PSScriptRoot 'verify-release.ps1') -ZipPath $zipPath -ChecksumFile $checksumPath

Write-Output "Staging directory: $stageDir"
Write-Output "Zip: $zipPath"
Write-Output "Zip size: $((Get-Item -LiteralPath $zipPath).Length) bytes"
Write-Output "SHA-256: $zipHash"
Write-Output "Checksum file: $checksumPath"
