<#
.SYNOPSIS
  Suzu recipe 2: build / test runner progress over loopback.
.EXAMPLE
  pwsh -File examples/build-test.ps1 -Sample
  suzu run tests -- cargo test --all-targets
#>
param(
    [switch]$Sample,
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

$stages = @(
    @{ Pct = 20; Label = "Format check"; Action = { Start-Sleep -Milliseconds 300 } },
    @{ Pct = 55; Label = "Lint";         Action = { Start-Sleep -Milliseconds 300 } },
    @{ Pct = 90; Label = "Unit tests";   Action = { Start-Sleep -Milliseconds 300 } }
)

$finished = $false
try {
    foreach ($stage in $stages) {
        Send-Suzu "progress ci $($stage.Pct)% $($stage.Label)"
        & $stage.Action
    }
    Send-Suzu "progress ci done All checks passed"
    $finished = $true
    Write-Output "Sample build & test pipeline passed."
} finally {
    if (-not $finished) { Send-Suzu "progress ci fail Checks interrupted" }
}
