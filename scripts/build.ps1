<#
.SYNOPSIS
Build Suzu release binaries into dist/ and clean up Rust's target/ bloat.

.EXAMPLE
.\scripts\build.ps1                       # Build Windows x86_64 release & clean target/
.\scripts\build.ps1 -Target fleet         # Build Windows x86_64 + Linux x86_64 + Linux i686 (VAIO)
.\scripts\build.ps1 -Target all           # Build all targets including Linux aarch64
.\scripts\build.ps1 -CleanOnly            # Just clean up target/
.\scripts\build.ps1 -CleanOnly -PurgeCaches
#>
[CmdletBinding()]
param(
    [string[]]$Target = @('host'),
    [switch]$WithFirmware,
    [switch]$KeepTarget,
    [switch]$NoDockerCache,
    [switch]$CleanOnly,
    [switch]$PurgeCaches
)

$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot

function Find-Python {
    foreach ($candidate in @(
        (Get-Command python3 -ErrorAction SilentlyContinue | ForEach-Object Source),
        (Get-Command python -ErrorAction SilentlyContinue | ForEach-Object Source)
    )) {
        if ($candidate) {
            try {
                & $candidate -c "import sys; assert sys.version_info >= (3, 10)" 2>$null
                if ($LASTEXITCODE -eq 0) { return $candidate }
            } catch {}
        }
    }
    throw "Python 3.10+ not found on PATH. Run .\scripts\setup-dev.ps1 first."
}

$py = Find-Python
$pyArgs = @("$RepoRoot\tools\build_release.py")

if ($CleanOnly) {
    $pyArgs += '--clean-only'
} else {
    foreach ($t in $Target) {
        $pyArgs += @('--target', $t)
    }
}
if ($WithFirmware)  { $pyArgs += '--with-firmware' }
if ($KeepTarget)    { $pyArgs += '--keep-target' }
if ($NoDockerCache) { $pyArgs += '--no-docker-cache' }
if ($PurgeCaches)   { $pyArgs += '--purge-caches' }

& $py @pyArgs
exit $LASTEXITCODE
