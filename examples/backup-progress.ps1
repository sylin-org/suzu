<#
.SYNOPSIS
  Suzu recipe 1: report incremental backup progress over loopback.
.EXAMPLE
  pwsh -File examples/backup-progress.ps1 -Sample
  pwsh -File examples/backup-progress.ps1 -Paths .\docs,.\notes -Destination .\backup-out
#>
param(
    [switch]$Sample,
    [string[]]$Paths = @(),
    [string]$Destination = ".\backup-out",
    [string]$SuzuUrl = "http://127.0.0.1:7899/api/v1/cmd"
)

$ErrorActionPreference = "Stop"

function Send-Suzu([string]$Line) {
    try {
        Invoke-RestMethod -Method Post -Uri $SuzuUrl -ContentType "text/plain" `
            -Body $Line -TimeoutSec 1 | Out-Null
    } catch {
        # Stay transparent when `suzu serve` is offline.
    }
}

if ($Sample -or $Paths.Count -eq 0) {
    $Sample = $true
    $Paths = @("docs", "photos", "configs", "projects")
} else {
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
}

$completed = $false
try {
    $total = $Paths.Count
    for ($i = 0; $i -lt $total; $i++) {
        $item = $Paths[$i]
        $pct = [int][Math]::Floor((($i + 1) * 100) / $total)
        Send-Suzu "progress backup ${pct}% Backing up item $($i + 1) of $total"
        if ($Sample) {
            Start-Sleep -Milliseconds 350
        } else {
            Copy-Item -Recurse -Force -LiteralPath $item -Destination $Destination
        }
    }
    $completed = $true
    Send-Suzu "progress backup done Backed up $total item(s)"
    Write-Output "Backup complete ($total item(s))."
} finally {
    if (-not $completed) {
        Send-Suzu "progress backup fail Backup interrupted"
    }
}
