# Report work to Suzu

These examples send short status updates to a local Suzu service. Your script or application still owns the actual work, including decisions and retries; Suzu only displays the latest activity and forgets it if updates stop.

The inline `suzu` CLI commands below work with any installation. The sample scripts in `examples/` require a checkout of this repository.

## Try a sample

With `suzu serve` running, open `suzu pulse` or [the dashboard](http://127.0.0.1:7899/app/), then run any sample from the repository root in another terminal. Each script simulates work and keeps going even if Suzu is unreachable, so a clean exit alone does not confirm delivery. Run `suzu log` to check the completion event.

| Recipe | POSIX shell | PowerShell |
| --- | --- | --- |
| Backup | `sh examples/backup-progress.sh --sample` | `pwsh -File examples/backup-progress.ps1 -Sample` |
| Build and tests | `sh examples/build-test.sh --sample` | `pwsh -File examples/build-test.ps1 -Sample` |
| Agent approval | `sh examples/agent-hook.sh --sample` | `pwsh -File examples/agent-hook.ps1 -Sample` |

By default, updates go to `http://127.0.0.1:7899/api/v1/cmd`. The PowerShell scripts accept `-SuzuUrl`. The shell scripts prefer `suzu -` on `PATH` and fall back to `curl` with `SUZU_URL` (note that `suzu` itself uses `--host <addr>` and does not read `SUZU_URL`).

## Adapt a recipe

### Backup

[Shell](backup-progress.sh) · [PowerShell](backup-progress.ps1)

Sample mode reports progress across four simulated items. Outside sample mode, passing paths copies files to a destination that defaults to `./backup-out`, so check the destination before running it on real data. If you already use a backup tool, leave file handling to it and emit these lines at each stage:

```sh
suzu progress backup 25% "Copying photos"
suzu progress backup 80% "Checking archive"
suzu progress backup done "Archive verified"
```

### Build and tests

[Shell](build-test.sh) · [PowerShell](build-test.ps1)

To follow a real command in a Rust project, run `suzu run tests -- cargo test`; the wrapper refreshes the activity every 10 seconds. Use the staged sample scripts when you want to report real percentages yourself. See [producer commands](../docs/protocol.md#5-producer-commands) and [command exit status](../docs/compatibility.md#command-exit-status) for wrapper behavior, signal handling, and label privacy.

### Agent approval

[Shell](agent-hook.sh) · [PowerShell](agent-hook.ps1) · [MCP client example](mcp-client.json)

Call the hook whenever the tool changes state. The display prompt is informational only, so approval stays in the tool that asked for it.

```sh
sh examples/agent-hook.sh start "Reviewing changes"
sh examples/agent-hook.sh wait "Approve edit?"
sh examples/agent-hook.sh resume "Checking the result"
sh examples/agent-hook.sh done "Ready for review"
```

Give each concurrent task its own ID, and keep labels short, single-line, and free of sensitive arguments or prompts. Waiting activities take priority over running ones; `done` and `fail` close the activity with a timed alert, while `clear` removes it without an alert.

With a 0.6 CLI and service, wrap the agent with `suzu run agent -- <command>` and use the same ID in its hook (the examples default to `agent`). Send `wait` when the tool requests approval and `resume` when it continues. The wrapper renews the current state every ten seconds, including long waits. Let the wrapper report the final result to avoid duplicate alerts. Without a wrapper, a live producer can send `suzu renew agent` before expiry. It must stop renewing on cancellation or exit.

Activities expire after 30 seconds unless refreshed. If an AI agent is blocked waiting for human approval and cannot send heartbeats via MCP, combine `progress <id> wait` with a lasting badge (`badge bell` or `badge alert`, 10-minute default TTL) and a `warn` event, run a lightweight refresh loop in your host-side hook, or increase `"progress."` under `[ttl_secs]` in [suzu.toml](../docs/configuration.md).

### Coding agents and long waits

For clients that read `mcpServers`, merge the [JSON example](mcp-client.json) into your local MCP settings. For a TOML client such as Codex, the equivalent entry is

```toml
[mcp_servers.suzu]
command = "suzu"
args = ["mcp"]
```

Ask the client to call `suzu_state` with `{}` to read the display. Use `suzu_cmd` with `{"lines":"progress agent wait Review changes"}` to signal a wait. Keep approval in the original application.

For an external hook, map the application’s lifecycle events to the script actions. These examples take an event-first, one-line JSON message. The hook ignores prompt and label fields and chooses a generic message. Pass a short, deliberately public label as an explicit argument if needed.

```sh
printf '%s\n' '{"event":"waiting"}' | sh examples/agent-hook.sh --stdin
sh examples/agent-hook.sh renew
sh examples/agent-hook.sh resume
sh examples/agent-hook.sh clear
```

```powershell
'{"event":"waiting"}' | pwsh -File examples/agent-hook.ps1 -FromStdin
pwsh -File examples/agent-hook.ps1 -Action renew
pwsh -File examples/agent-hook.ps1 -Action resume
pwsh -File examples/agent-hook.ps1 -Action clear
```

Choose IDs with a lowercase letter or digit first and up to 63 more lowercase letters, digits, dots, underscores or hyphens. Use `SUZU_AGENT_ID` in shell or `-AgentId` in PowerShell. A one-shot hook exits immediately. For waits longer than 30 seconds, run the parent under `suzu run agent -- …` or have the producer call `renew` every ten seconds until it finishes. For a large single copy, wrap the copy command with `suzu run backup -- …`. The backup examples display item counts and keep filenames local.

## Show status badges

Call `suzu badge` from a cron job, systemd timer, VPN hook, or maintenance script to show an ongoing condition across attached displays:

```sh
# Example: keep a padlock visible while a VPN tunnel is up (renew every 5 min)
suzu badge lock

# Combine an event with a lasting badge when something needs attention
suzu badge lock off
suzu error vpn "Tunnel disconnected"
suzu badge alert

# Clear the alert and restore the padlock when connectivity returns
suzu badge alert off
suzu badge lock
suzu ok vpn "Tunnel restored"
```

## Send a batch

`suzu -` reads all of stdin until EOF and sends one batch request. Leave off the `suzu` prefix and shell quoting inside each line:

```sh
printf '%s\n' 'badge sync' 'set build.tests 38' 'progress build 90% Linking' | suzu -
```

The same lines work over [HTTP and MCP](../docs/protocol.md#5-producer-commands). A failing line does not roll back commands that succeeded.

[Back to Suzu](../README.md)
