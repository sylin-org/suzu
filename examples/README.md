# Suzu Integration Recipes

Small, inspectable examples showing how external producers report work in progress and outcomes to Suzu over loopback (`127.0.0.1:7899`) — with **zero daemon coupling, zero accounts, and zero cleanup on crashes**.

Every recipe can be copied, customized, or deleted without touching Suzu itself.

| Recipe | Purpose | Interface used | Scripts |
| --- | --- | --- | --- |
| **1. Backup progress** | Percentage progress for incremental backups, with safe interruption handling | `suzu` CLI or loopback HTTP `/api/v1/cmd` | [backup-progress.sh](backup-progress.sh) · [backup-progress.ps1](backup-progress.ps1) |
| **2. Build & test run** | Transparent `suzu run` wrapper + multi-stage pipeline progress | `suzu run`, stdin (`suzu -`), loopback HTTP | [build-test.sh](build-test.sh) · [build-test.ps1](build-test.ps1) |
| **3. Coding agent hook** | Show when an AI coding agent is running or waiting for your approval | CLI / HTTP hook + stdio MCP (`suzu mcp`) | [agent-hook.sh](agent-hook.sh) · [agent-hook.ps1](agent-hook.ps1) · [mcp-client.json](mcp-client.json) |

## Quick local test (no external services required)

All three recipes include a `--sample` / `-Sample` mode that runs locally against loopback alone (and succeeds cleanly even if `suzu serve` is stopped):

```sh
# Linux / macOS (POSIX sh / bash)
sh examples/backup-progress.sh --sample
sh examples/build-test.sh --sample
sh examples/agent-hook.sh --sample
```

```powershell
# Windows (PowerShell)
pwsh -File examples/backup-progress.ps1 -Sample
pwsh -File examples/build-test.ps1 -Sample
pwsh -File examples/agent-hook.ps1 -Sample
```

## Design guarantees

- **Offline transparency:** If `suzu serve` is not running, every recipe still finishes its job and returns the underlying command's exact exit code without noisy errors.
- **No stuck state on crashes:** Even if a script is hard-killed (`SIGKILL` / power cut) before its `done` or `fail` trap runs, Suzu's 30-second activity TTL expires the entry automatically and returns displays to normal monitoring.
- **Approvals stay in your tool:** Suzu only *shows* that an agent is waiting (`progress agent wait "Approve edit?"`). Your coding agent or shell hook remains solely responsible for prompting and approving actions.
