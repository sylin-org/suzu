<#
.SYNOPSIS
  Suzu recipe 3: coding agent lifecycle hook (running / waiting for approval / done).
.EXAMPLE
  pwsh -File examples/agent-hook.ps1 -Sample
  pwsh -File examples/agent-hook.ps1 -Action wait -Label "Approve shell command?"
  '{"event":"waiting","prompt":"Approve migration?"}' | pwsh -File examples/agent-hook.ps1 -FromStdin
#>
param(
    [switch]$Sample,
    [switch]$FromStdin,
    [ValidateSet("start", "running", "resume", "wait", "waiting", "approval", "done", "complete", "fail", "error", "clear", "stop", "renew")]
    [string]$Action = "running",
    [string]$Label = "",
    [string]$AgentId = "agent",
    [string]$SuzuUrl = "http://127.0.0.1:7899/api/v1/cmd"
)

$ErrorActionPreference = "Stop"

if ($AgentId -cnotmatch '\A[a-z0-9][a-z0-9._-]{0,63}\z') { exit 2 }

function Send-Suzu([string]$Line) {
    try {
        Invoke-RestMethod -Method Post -Uri $SuzuUrl -ContentType "text/plain" `
            -Body $Line -TimeoutSec 1 | Out-Null
    } catch {
        # Stay transparent when `suzu serve` is offline.
    }
}

function Invoke-Dispatch([string]$Act, [string]$Text) {
    $Text = ($Text -replace '[\p{Cc}\p{Zl}\p{Zp}]', ' ').Trim()
    if ($Text.Length -gt 48) {
        $Text = $Text.Substring(0, 48)
        if ([char]::IsHighSurrogate($Text[47])) { $Text = $Text.Substring(0, 47) }
    }
    switch ($Act.ToLowerInvariant()) {
        { $_ -in "start", "resume", "running" } {
            $msg = if ($Text) { "Working $Text" } else { "Working" }
            Send-Suzu "progress $AgentId $msg"
        }
        { $_ -in "wait", "waiting", "approval" } {
            $msg = if ($Text) { $Text } else { "Waiting for approval" }
            Send-Suzu "progress $AgentId wait $msg"
        }
        { $_ -in "done", "complete" } {
            $msg = if ($Text) { $Text } else { "Task complete" }
            Send-Suzu "progress $AgentId done $msg"
        }
        { $_ -in "fail", "error" } {
            $msg = if ($Text) { $Text } else { "Task failed" }
            Send-Suzu "progress $AgentId fail $msg"
        }
        "renew" { Send-Suzu "renew $AgentId" }
        { $_ -in "clear", "stop" } {
            Send-Suzu "progress $AgentId clear"
        }
    }
}

if ($FromStdin) {
    $raw = [Console]::In.ReadToEnd()
    try { $parsed = $raw | ConvertFrom-Json -ErrorAction Stop } catch { exit 0 }
    if ($parsed.event -is [string]) { Invoke-Dispatch $parsed.event "" }
    exit 0
}

if ($Sample) {
    $finished = $false
    try {
        Invoke-Dispatch "start"  "Inspecting workspace"
        Start-Sleep -Milliseconds 350
        Invoke-Dispatch "wait"   "Approve file edit?"
        Start-Sleep -Milliseconds 500
        Invoke-Dispatch "resume" "Running tests"
        Start-Sleep -Milliseconds 350
        Invoke-Dispatch "done"   "Ready for review"
        $finished = $true
    } finally {
        if (-not $finished) { Invoke-Dispatch "clear" "" }
    }
    Write-Output "Sample agent hook lifecycle complete."
    exit 0
}

Invoke-Dispatch $Action $Label
