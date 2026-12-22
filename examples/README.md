# Report work to Suzu

These examples send short updates to a local Suzu service. The script or application owns the work, including decisions and retries. Suzu displays the latest activity and forgets it if updates stop.

## Try a sample

Use a running `suzu serve` and open `suzu pulse` or [the dashboard](http://127.0.0.1:7899/app/). Run a sample from the repository root in another terminal. Each sample uses simulated work. The scripts continue if the service is unavailable, so successful script output alone does not confirm delivery. Use `suzu log` to check the completion event.

| Recipe | POSIX shell | PowerShell |
| --- | --- | --- |
| Backup | `sh examples/backup-progress.sh --sample` | `pwsh -File examples/backup-progress.ps1 -Sample` |
| Build and tests | `sh examples/build-test.sh --sample` | `pwsh -File examples/build-test.ps1 -Sample` |
| Agent approval | `sh examples/agent-hook.sh --sample` | `pwsh -File examples/agent-hook.ps1 -Sample` |

The default destination is `http://127.0.0.1:7899/api/v1/cmd`. The PowerShell scripts accept `-SuzuUrl`. The shell scripts prefer `suzu -` on `PATH` and use `curl` with `SUZU_URL` as a fallback.

## Adapt a recipe

**Backup** · [Shell](backup-progress.sh) · [PowerShell](backup-progress.ps1)

The sample reports progress across four items. Outside sample mode, supplying paths copies files to a destination that defaults to `./backup-out`. Review the destination before copying. For an existing backup program, leave file handling to it and send these messages at the corresponding stages.

```sh
suzu progress backup 25% "Copying photos"
suzu progress backup 80% "Checking archive"
suzu progress backup done "Archive verified"
```

**Build and tests** · [Shell](build-test.sh) · [PowerShell](build-test.ps1)

Use `suzu run tests -- cargo test` to follow a real command in a Rust project. The wrapper refreshes every ten seconds. Use the staged samples when you can report meaningful percentages yourself. See [command exit status](../docs/compatibility.md#command-exit-status) for wrapper behavior and label privacy.

**Agent approval** · [Shell](agent-hook.sh) · [PowerShell](agent-hook.ps1) · [MCP client example](mcp-client.json)

Call a hook when the originating tool changes state. The prompt is informational. Approval stays in the tool that requested it.

```sh
sh examples/agent-hook.sh start "Reviewing changes"
sh examples/agent-hook.sh wait "Approve edit?"
sh examples/agent-hook.sh resume "Checking the result"
sh examples/agent-hook.sh done "Ready for review"
```

Send a fresh update within 30 seconds for long steps, including waits. Use a distinct ID for each concurrent task. `wait` takes priority over running work. `done` and `fail` end the activity with a timed event. `clear` removes it silently. Use short, single-line labels without sensitive arguments or prompts.

## Show status badges

Use `suzu badge` from a cron job, systemd timer, VPN hook, or maintenance script to surface an ongoing condition on every attached display:

```sh
# Example: keep a padlock visible while a VPN tunnel is up (renew every 5 min)
suzu badge lock --ttl 600

# Combine an event with a lasting badge when something needs attention
suzu error vpn "Tunnel disconnected"
suzu badge alert

# Clear the alert and restore the padlock when connectivity returns
suzu badge alert off
suzu badge lock
suzu ok vpn "Tunnel restored"
```

## Send a batch

Use `suzu -` to read raw commands from stdin. Omit the `suzu` prefix and shell quoting inside each line.

```sh
printf '%s\n' 'badge sync --ttl 120' 'set build.tests 38' 'progress build 90% Linking' | suzu -
```

The same lines work in the [HTTP and MCP interfaces](../docs/protocol.md#5-producer-commands). A failed line does not undo successful commands.

[Back to Suzu](../README.md)
