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
    [string]$PreviousBinary = '',
    [string]$Version = 'latest',
    [switch]$AutoStart,
    [switch]$NoShortcut,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'
$Repo = 'sylin-org/suzu'
$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Suzu'
$DestExe = Join-Path $InstallDir 'suzu.exe'
$TaskName = 'SuzuServe'
$ShortcutPath = Join-Path ([Environment]::GetFolderPath('Programs')) 'Suzu Dashboard.lnk'

function Broadcast-EnvChange {
    try {
        if (-not ('SuzuNative.Methods' -as [type])) {
            Add-Type -Namespace SuzuNative -Name Methods -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(
    IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@ -ErrorAction SilentlyContinue | Out-Null
        }
        $result = [UIntPtr]::Zero
        [SuzuNative.Methods]::SendMessageTimeout(
            [IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 2, 1000, [ref]$result
        ) | Out-Null
    } catch {
        # Best-effort notification; new shells still read the registry PATH.
    }
}

function Remove-FromUserPath([string]$Dir) {
    $cur = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $cur) { return }
    $parts = $cur -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ine $Dir.TrimEnd('\')) }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
    Broadcast-EnvChange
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
        Broadcast-EnvChange
        Write-Host "  Added $Dir to user PATH"
    }
}

function Install-StartMenuShortcut([string]$ExePath, [string]$LinkPath) {
    try {
        $shell = New-Object -ComObject WScript.Shell
        $sc = $shell.CreateShortcut($LinkPath)
        $sc.TargetPath = $ExePath
        $sc.Arguments = 'launch'
        $sc.WorkingDirectory = Split-Path -Parent $ExePath
        $sc.Description = 'Open the Suzu presence display dashboard'
        $sc.WindowStyle = 7 # Minimized console while launching default browser
        $sc.Save()
        Write-Host "  Added Start Menu shortcut: Suzu Dashboard"
    } catch {
        Write-Warning "Could not create Start Menu shortcut: $_"
    }
}

function Get-OwnedTask {
    $task = Get-ScheduledTask -TaskPath '\' -TaskName $TaskName -ErrorAction SilentlyContinue
    if ($task -and (@($task.Actions).Count -ne 1 -or $task.Actions[0].Execute -ine $DestExe -or
        $task.Actions[0].Arguments -ine 'serve')) { throw "Unrecognized $TaskName task." }
    return $task
}

function Assert-OwnedFile($File,$Hash,$Original) {
    if (!(Test-Path -LiteralPath $File)) { return }
    $actual = (Get-FileHash -LiteralPath $File).Hash
    if ($Hash -and $Hash -eq $actual) { return }
    if ($Original -and (Test-Path -LiteralPath $Original -PathType Leaf) -and
        (Get-FileHash -LiteralPath $Original).Hash -eq $actual) { return }
    throw 'Unrecognized executable. For legacy installations supply the matching original with -PreviousBinary.'
}

function Get-OwnedProcess {
    Get-Process -Name suzu -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $DestExe }
}

function Send-SuzuInterrupt([int]$ProcessId) {
    # CTRL_C_EVENT is console-wide. Only signal an isolated task console.
    $code = @'
$ErrorActionPreference='Stop'
Add-Type -Namespace Suzu -Name Ctrl -MemberDefinition @"
[DllImport("kernel32.dll")] public static extern bool FreeConsole();
[DllImport("kernel32.dll")] public static extern bool AttachConsole(uint pid);
[DllImport("kernel32.dll")] public static extern uint GetConsoleProcessList([Out] uint[] ids, uint size);
[DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(IntPtr handler, bool ignore);
[DllImport("kernel32.dll")] public static extern bool GenerateConsoleCtrlEvent(uint evt, uint group);
"@
$targetId=__PID__
[void][Suzu.Ctrl]::FreeConsole()
if (![Suzu.Ctrl]::AttachConsole($targetId)) { exit 1 }
try {
    $ids=[uint32[]]::new(3)
    if ([Suzu.Ctrl]::GetConsoleProcessList($ids,3) -ne 2 -or $ids -notcontains $targetId -or $ids -notcontains $PID) { exit 2 }
    if (![Suzu.Ctrl]::SetConsoleCtrlHandler([IntPtr]::Zero,$true)) { exit 3 }
    if (![Suzu.Ctrl]::GenerateConsoleCtrlEvent(0,0)) { exit 4 }
    Start-Sleep -Milliseconds 250
} finally { [void][Suzu.Ctrl]::FreeConsole() }
'@
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($code.Replace('__PID__', "$ProcessId")))
    $helper = Start-Process -FilePath "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -WindowStyle Hidden -PassThru -ArgumentList "-NoProfile -EncodedCommand $encoded"
    if (!$helper.WaitForExit(15000) -or $helper.ExitCode) { throw 'Cannot safely signal this console. Stop the installed Suzu with Ctrl+C and retry.' }
}

function Stop-OwnedServer($Task) {
    $running = @(Get-OwnedProcess)
    if (!$running.Count) { return }
    if ($running.Count -ne 1 -or !$Task -or $Task.State -ne 'Running') { throw 'Close the per-user Suzu process with Ctrl+C first.' }
    $p = $running[0]
    $command = (Get-CimInstance Win32_Process -Filter "ProcessId=$($p.Id)").CommandLine
    if ($command -notmatch ('^"?' + [regex]::Escape($DestExe) + '"?\s+serve\s*$') -or $p.HasExited) {
        throw 'The running executable is not the managed task.'
    }
    Send-SuzuInterrupt $p.Id
    if (!$p.WaitForExit(300000) -or @(Get-OwnedProcess).Count) { throw 'Suzu still draining. Executable retained.' }
}

function Start-VerifiedTask([string]$Version) {
    $start = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    Start-ScheduledTask -TaskPath '\' -TaskName $TaskName
    for ($i=0; $i -lt 30; $i++) {
        Start-Sleep -Seconds 1
        try {
            $info = Invoke-RestMethod -Uri 'http://127.0.0.1:7899/api/v1/info' -TimeoutSec 2
            if ($info.started_at_unix_ms -ge $start -and "suzu $($info.version)" -eq $Version -and
                $null -ne $info.last_sample_age_ms -and $info.last_sample_age_ms -lt 5000 -and
                @(Get-OwnedProcess).Count -eq 1 -and (Get-OwnedTask).State -eq 'Running') { return }
        } catch { continue }
    }
    throw 'Scheduled task failed loopback readiness.'
}

function Read-SuzuVersion($File) {
    $versionText = & $File --version
    if ($LASTEXITCODE -ne 0 -or $versionText -notmatch '^suzu \d+\.\d+\.\d+') { throw 'Invalid Suzu binary.' }
    return $versionText
}

function Set-InstalledBinary($Source,$Task,[bool]$Start) {
    $stage = Join-Path $InstallDir ("suzu-new-" + [guid]::NewGuid() + ".exe")
    $old = "$stage.previous"
    $resume = $Task -and $Task.State -eq 'Running'
    $created = $false
    $changed = $false
    try {
        Copy-Item -LiteralPath $Source -Destination $stage
        $versionText = Read-SuzuVersion $stage
        Stop-OwnedServer $Task
        if (Test-Path -LiteralPath $DestExe) { [IO.File]::Replace($stage, $DestExe, $old) }
        else { [IO.File]::Move($stage, $DestExe) }
        $changed = $true
        if ($Start -and !$Task) {
            $action = New-ScheduledTaskAction -Execute $DestExe -Argument 'serve'
            $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
            $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
            Register-ScheduledTask -TaskPath '\' -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings | Out-Null
            $created = $true
        }
        if ($Start -or $resume) { Start-VerifiedTask $versionText }
    } catch {
        if ($changed) {
            Stop-OwnedServer (Get-OwnedTask)
            if ($created) { Unregister-ScheduledTask -TaskPath '\' -TaskName $TaskName -Confirm:$false }
            if (Test-Path -LiteralPath $old) { [IO.File]::Replace($old, $DestExe, "$stage.failed") }
            else { Remove-Item -LiteralPath $DestExe }
        }
        if ($resume -and !(Get-OwnedProcess)) { Start-VerifiedTask (Read-SuzuVersion $DestExe) }
        throw
    } finally { Remove-Item -LiteralPath $stage,"$stage.failed" -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
}

$Receipt = Join-Path $InstallDir 'suzu-install.json'
foreach ($item in @($InstallDir,$DestExe,$Receipt,$ShortcutPath)) {
    if ((Test-Path -LiteralPath $item) -and ((Get-Item -LiteralPath $item -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Refusing linked path $item"
    }
}
$known = $null
if (Test-Path -LiteralPath $Receipt) {
    $known = Get-Content -LiteralPath $Receipt -Raw | ConvertFrom-Json
    if ($known.owner -ne 'suzu-user-install' -or $known.sha256 -notmatch '^[0-9a-f]{64}$') { throw 'Unrecognized installation receipt.' }
}
$task = Get-OwnedTask
if (!$PreviousBinary) { $PreviousBinary = if ($Binary) { $Binary } else { Join-Path $PSScriptRoot 'suzu.exe' } }
Assert-OwnedFile $DestExe $known.sha256 $PreviousBinary
$ownedLink = $false
if (Test-Path -LiteralPath $ShortcutPath) {
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($ShortcutPath)
    $ownedLink = $link.TargetPath -ieq $DestExe -and $link.Arguments -eq 'launch'
    if (!$ownedLink -and !$NoShortcut -and !$Uninstall) { throw 'Existing shortcut belongs to another installation.' }
}
if ($Uninstall) {
    Stop-OwnedServer $task
    if ($task) { Unregister-ScheduledTask -TaskPath '\' -TaskName $TaskName -Confirm:$false }
    if ($ownedLink) { Remove-Item -LiteralPath $ShortcutPath }
    if (Test-Path -LiteralPath $DestExe) { Remove-Item -LiteralPath $DestExe }
    if ($known) { Remove-Item -LiteralPath $Receipt }
    if ((Test-Path -LiteralPath $InstallDir) -and !(Get-ChildItem -LiteralPath $InstallDir -Force)) { [IO.Directory]::Delete($InstallDir) }
    Remove-FromUserPath $InstallDir
    return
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
    Set-InstalledBinary $srcExe $task ([bool]$AutoStart)
    @{owner='suzu-user-install'; sha256=(Get-FileHash -LiteralPath $DestExe).Hash} |
        ConvertTo-Json | Set-Content -LiteralPath $Receipt -Encoding UTF8
    Add-ToUserPath $InstallDir
    if (-not $NoShortcut) {
        Install-StartMenuShortcut $DestExe $ShortcutPath
    }

    $ver = & $DestExe --version
    Write-Host "==> Installed $ver to $DestExe"
    Write-Host "    Open a new terminal and run: suzu serve   (or: suzu launch / suzu pulse)"
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmpDir
}
