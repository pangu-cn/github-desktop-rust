[CmdletBinding()]
param(
    # Cargo target directory. A relative value is resolved against the repository root.
    # When omitted, CARGO_TARGET_DIR is honored, then <repo>/target is used.
    [string]$TargetDir = '',
    # Releases should update Cargo.lock only as an explicit, reviewed change.
    [switch]$AllowLockUpdate
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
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

if ($null -eq (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH. Install the toolchain from rust-toolchain.toml first.'
}

$cargoArgs = @('build', '--release', '-p', 'ghd-desktop')
if (-not $AllowLockUpdate) {
    $cargoArgs += '--locked'
}

$previousTargetDir = $env:CARGO_TARGET_DIR
$previousErrorAction = $ErrorActionPreference
$exitCode = 1
try {
    # Cargo reads this variable for all nested rustc invocations. Restore the
    # caller's value afterwards so the script does not leak process state.
    $env:CARGO_TARGET_DIR = $TargetDir
    # Windows PowerShell 5.1 turns redirected native stderr into non-terminating
    # ErrorRecords. Keep cargo verbose, then decide success solely by its code.
    $ErrorActionPreference = 'Continue'
    Push-Location -LiteralPath $repoRoot
    try {
        & cargo @cargoArgs
        $exitCode = $LASTEXITCODE
    } finally {
        Pop-Location
    }
} finally {
    $ErrorActionPreference = $previousErrorAction
    if ($null -eq $previousTargetDir) {
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    } else {
        $env:CARGO_TARGET_DIR = $previousTargetDir
    }
}

if ($exitCode -ne 0) {
    throw "cargo build failed with exit code $exitCode."
}

$exePath = Join-Path $TargetDir 'release\ghd-desktop.exe'
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    throw "cargo succeeded but the expected executable was not found: $exePath"
}

Write-Output "Built ghd-desktop: $exePath"
