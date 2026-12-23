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

Activities expire after 30 seconds unless refreshed. If an AI agent is blocked waiting for human approval and cannot send heartbeats via MCP, combine `progress <id> wait` with a lasting badge (`badge bell` or `badge alert`, 10-minute default TTL) and a `warn` event, run a lightweight refresh loop in your host-side hook, or increase `"progress."` under `[ttl_secs]` in [suzu.toml](../docs/configuration.md).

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
