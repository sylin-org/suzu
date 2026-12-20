<#
.SYNOPSIS
Set up a Windows development environment for building Suzu.

.DESCRIPTION
Verifies (and optionally installs) Rust (with rustfmt + clippy), Python 3,
MSVC Build Tools, Docker Desktop (for Linux x86_64/i686/aarch64 cross-builds),
and optionally PlatformIO (`-WithFirmware`) for rebuilding C++ board firmwares.

.EXAMPLE
.\scripts\setup-dev.ps1
.\scripts\setup-dev.ps1 -WithFirmware
.\scripts\setup-dev.ps1 -CheckOnly
#>
[CmdletBinding()]
param(
    [switch]$WithFirmware,
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'

function Write-Status([string]$Label, [string]$State, [string]$Detail = '') {
    $pad = $Label.PadRight(22)
    if ($Detail) {
        Write-Host "  $pad [$State] $Detail"
    } else {
        Write-Host "  $pad [$State]"
    }
}

function Find-Exe([string[]]$Names) {
    foreach ($name in $Names) {
        $cmd = Get-Command $name -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd.Source }
    }
    return $null
}

Write-Host "==> Suzu Windows dev setup"

# 1. Rust / rustup
$rustup = Find-Exe @('rustup')
$cargo  = Find-Exe @('cargo')
if (-not $rustup) {
    if ($CheckOnly) {
        Write-Status 'Rust (rustup)' 'MISSING' 'Install from https://rustup.rs/ or winget install Rustlang.Rustup'
    } elseif (Find-Exe @('winget')) {
        Write-Host "  Installing Rustup via winget..."
        winget install --id Rustlang.Rustup -e --source winget --accept-package-agreements --accept-source-agreements
        $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
        $rustup = Find-Exe @('rustup')
        $cargo  = Find-Exe @('cargo')
    } else {
        Write-Status 'Rust (rustup)' 'MISSING' 'Install from https://rustup.rs/'
    }
}
if ($rustup -and $cargo) {
    $ver = (& rustc --version 2>$null)
    Write-Status 'Rust' 'OK' "$ver"
    if (-not $CheckOnly) {
        & $rustup component add rustfmt clippy | Out-Null
    }
    Write-Status 'rustfmt / clippy' 'OK' 'installed'
}

# 2. MSVC C++ Build Tools (required for x86_64-pc-windows-msvc & suzu_core tests)
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$clExe = Find-Exe @('cl')
if (-not $clExe -and (Test-Path $vswhere)) {
    $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
    if ($vsPath) {
        Write-Status 'MSVC Build Tools' 'OK' $vsPath
    } else {
        Write-Status 'MSVC Build Tools' 'MISSING' 'Install Visual Studio Build Tools (Desktop C++ workload)'
    }
} elseif ($clExe) {
    Write-Status 'MSVC Build Tools' 'OK' $clExe
} else {
    Write-Status 'MSVC Build Tools' 'WARN' 'cl.exe not on PATH (ok if Visual Studio / Build Tools is installed)'
}

# 3. Python 3 (used by tools/build_release.py & tools/build_firmware.py)
$python = Find-Exe @('python3', 'python')
if ($python) {
    $pyVer = (& $python --version 2>&1)
    Write-Status 'Python 3' 'OK' "$pyVer ($python)"
} else {
    Write-Status 'Python 3' 'MISSING' 'Install Python 3.10+ (winget install Python.Python.3.12)'
}

# 4. Docker (optional, required for cross-building Linux x86_64 / i686 / aarch64)
$docker = Find-Exe @('docker')
if ($docker) {
    $dVer = (& $docker --version 2>$null)
    Write-Status 'Docker' 'OK' "$dVer (Linux cross-builds ready)"
} else {
    Write-Status 'Docker' 'OPTIONAL' 'Install Docker Desktop to cross-build Linux x86_64 / i686 / aarch64'
}

# 5. PlatformIO (optional, only needed to modify & rebuild C++ board firmwares)
if ($WithFirmware) {
    $pio = Find-Exe @('pio')
    if (-not $pio -and (Test-Path "$env:USERPROFILE\.local\bin\pio.exe")) {
        $pio = "$env:USERPROFILE\.local\bin\pio.exe"
    }
    if (-not $pio -and -not $CheckOnly) {
        $uv = Find-Exe @('uv')
        if ($uv) {
            Write-Host "  Installing PlatformIO via uv..."
            & $uv tool install --python 3.12 platformio
            $pio = Find-Exe @('pio')
            if (-not $pio -and (Test-Path "$env:USERPROFILE\.local\bin\pio.exe")) {
                $pio = "$env:USERPROFILE\.local\bin\pio.exe"
            }
        } elseif ($python) {
            Write-Host "  Installing PlatformIO via pip..."
            & $python -m pip install --user platformio
            $pio = Find-Exe @('pio')
        }
    }
    if ($pio) {
        $pioVer = (& $pio --version 2>$null)
        Write-Status 'PlatformIO' 'OK' "$pioVer"
    } else {
        Write-Status 'PlatformIO' 'MISSING' 'Install via: uv tool install --python 3.12 platformio'
    }
} else {
    Write-Status 'PlatformIO' 'SKIP' 'Prebuilt firmware/dist/* images are committed; pass -WithFirmware to install'
}

Write-Host ""
Write-Host "Next steps:"
Write-Host "  Build current OS release:  .\scripts\build.ps1"
Write-Host "  Build all targets:         .\scripts\build.ps1 -Target all"
Write-Host "  Run local daemon:          cargo run -- serve"
