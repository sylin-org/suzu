<#
.SYNOPSIS
Install or uninstall Suzu on Windows (user-scoped, no admin required).

.DESCRIPTION
Installs `suzu.exe` into `%LOCALAPPDATA%\Programs\Suzu`, adds it to the user's
PATH, and optionally registers a login Scheduled Task (`-AutoStart`) to run
`suzu serve` in the background.

Works offline from a local binary (`-Binary .\suzu.exe` or an extracted release
zip) or online by downloading the verified binary from GitHub Releases.

.EXAMPLE
.\install.ps1                        # Install from local suzu.exe or latest GitHub Release
.\install.ps1 -AutoStart             # Also start `suzu serve` automatically on login
.\install.ps1 -Binary .\dist\suzu-windows-x86_64.exe
.\install.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [string]$Binary = '',
    [string]$Version = 'latest',
    [switch]$AutoStart,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'
$Repo = 'sylin-org/suzu'
$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Suzu'
$DestExe = Join-Path $InstallDir 'suzu.exe'
$TaskName = 'SuzuServe'

function Remove-FromUserPath([string]$Dir) {
    $cur = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $cur) { return }
    $parts = $cur -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ine $Dir.TrimEnd('\')) }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
}

function Add-ToUserPath([string]$Dir) {
    $cur = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @()
    if ($cur) { $parts = $cur -split ';' | Where-Object { $_ } }
    $exists = $parts | Where-Object { $_.TrimEnd('\') -ieq $Dir.TrimEnd('\') }
    if (-not $exists) {
        $newPath = (($parts + $Dir) -join ';')
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        $env:Path = "$Dir;$env:Path"
        Write-Host "  Added $Dir to user PATH"
    }
}

if ($Uninstall) {
    Write-Host "==> Uninstalling Suzu..."
    if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
        Write-Host "  Removed scheduled task '$TaskName'"
    }
    Get-Process -Name suzu -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    if (Test-Path $InstallDir) {
        Remove-Item -Recurse -Force $InstallDir
    }
    Remove-FromUserPath $InstallDir
    Write-Host "==> Suzu removed."
    exit 0
}

$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("suzu-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
    $srcExe = $null
    if ($Binary) {
        if (-not (Test-Path $Binary)) { throw "Binary not found: $Binary" }
        $srcExe = (Resolve-Path $Binary).Path
    } elseif (Test-Path (Join-Path $PSScriptRoot 'suzu.exe')) {
        $srcExe = (Join-Path $PSScriptRoot 'suzu.exe')
    } else {
        $asset = 'suzu-windows-x86_64.exe'
        $baseUrl = if ($Version -eq 'latest') {
            "https://github.com/$Repo/releases/latest/download"
        } else {
            "https://github.com/$Repo/releases/download/$Version"
        }
        $dlExe = Join-Path $tmpDir $asset
        $dlSums = Join-Path $tmpDir 'SHA256SUMS.txt'
        Write-Host "==> Downloading $asset ($Version)..."
        Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/$asset" -OutFile $dlExe
        Invoke-WebRequest -UseBasicParsing -Uri "$baseUrl/SHA256SUMS.txt" -OutFile $dlSums

        $expected = (Get-Content $dlSums | Where-Object { $_ -match "\s+$([regex]::Escape($asset))$" } | Select-Object -First 1)
        if (-not $expected) { throw "Checksum for $asset missing from SHA256SUMS.txt" }
        $expectedHash = ($expected -split '\s+')[0].ToLowerInvariant()
        $actualHash = (Get-FileHash -Algorithm SHA256 -Path $dlExe).Hash.ToLowerInvariant()
        if ($actualHash -ne $expectedHash) {
            throw "SHA-256 mismatch for ${asset}: expected $expectedHash, got $actualHash"
        }
        Write-Host "  SHA-256 verified ($($actualHash.Substring(0, 12)))"
        $srcExe = $dlExe
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Force $srcExe $DestExe
    Add-ToUserPath $InstallDir

    if ($AutoStart) {
        $action = New-ScheduledTaskAction -Execute $DestExe -Argument 'serve'
        $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
        $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
        Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -Force | Out-Null
        Start-ScheduledTask -TaskName $TaskName
        Write-Host "  Registered and started login task '$TaskName'"
    }

    $ver = & $DestExe --version
    Write-Host "==> Installed $ver to $DestExe"
    Write-Host "    Open a new terminal and run: suzu serve   (or: suzu pulse)"
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmpDir
}
