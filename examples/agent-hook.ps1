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
    [ValidateSet("start", "running", "resume", "wait", "waiting", "approval", "done", "complete", "fail", "error", "clear", "stop")]
    [string]$Action = "running",
    [string]$Label = "",
    [string]$AgentId = "agent",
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

function Invoke-Dispatch([string]$Act, [string]$Text) {
    switch ($Act.ToLowerInvariant()) {
        { $_ -in "start", "resume", "running" } {
            $msg = if ($Text) { $Text } else { "Working" }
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
        { $_ -in "clear", "stop" } {
            Send-Suzu "progress $AgentId clear"
        }
    }
}

if ($FromStdin) {
    $raw = [Console]::In.ReadToEnd()
    $parsed = $raw | ConvertFrom-Json
    $ev = if ($parsed.event) { [string]$parsed.event } else { "running" }
    $txt = if ($parsed.prompt) { [string]$parsed.prompt } elseif ($parsed.label) { [string]$parsed.label } else { "" }
    Invoke-Dispatch $ev $txt
    exit 0
}

if ($Sample) {
    Invoke-Dispatch "start"  "Inspecting workspace"
    Start-Sleep -Milliseconds 350
    Invoke-Dispatch "wait"   "Approve file edit?"
    Start-Sleep -Milliseconds 500
    Invoke-Dispatch "resume" "Running tests"
    Start-Sleep -Milliseconds 350
    Invoke-Dispatch "done"   "Ready for review"
    Write-Output "Sample agent hook lifecycle complete."
    exit 0
}

Invoke-Dispatch $Action $Label
