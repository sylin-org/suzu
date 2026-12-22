# Configure Suzu

`suzu serve` works without a configuration file. The service reads `suzu.toml` at startup. Dashboard device controls take effect immediately.

## Find the active file

Open [service info](http://127.0.0.1:7899/api/v1/info) on the host and look for `config_path` and `config_exists`. An explicit `suzu serve --config PATH` takes precedence over the user defaults.

| How Suzu starts | Default file |
| --- | --- |
| Windows user | `%APPDATA%\suzu\suzu.toml` |
| Windows service (`Suzu`) | `C:\ProgramData\Suzu\suzu.toml` |
| Unix user, including macOS | `$XDG_CONFIG_HOME/suzu/suzu.toml` or `~/.config/suzu/suzu.toml` |
| Linux systemd unit `suzu@<user>.service` | `/var/lib/suzu/<user>/suzu.toml` |
| Linux OpenRC or runit service | `/var/lib/suzu/suzu.toml` |
| FreeBSD rc.d service | `/var/db/suzu/suzu.toml` |

Suzu writes a temporary file beside the configuration, then renames it. The service user needs write access to that directory. Saving device settings rewrites the file from the running configuration. Apply manual edits at the next service start before making further dashboard changes.

## Example

This example gives a Linux storage server a short display name, watches its data volume, and leaves firmware updates to the operator. Keep top-level options above the table headings.

```toml
host_name = "archive"
disk_mount = "/data"
auto_update = false
sample_ms = 1000
overlay_secs = 6

[alerts]
enabled = true
cpu_warn = 95
mem_warn = 90
disk_warn = 85
gpu_warn = 90
hysteresis = 5

[ttl_secs]
"sys." = 10
"progress." = 30
"badge." = 600
"backup." = 120
"*" = 3600
```

Use an actual mount point for `disk_mount`. On Windows, a TOML literal such as `disk_mount = 'D:\'` preserves the backslash. The default is the Windows system drive or `/` on Unix. If the selected mount is missing, Suzu uses the largest mounted filesystem it can read. The API reports the requested mount even when the fallback is in use.

## Readings and alerts

- `sample_ms` defaults to 1000 and is limited to 250–60000 milliseconds. Suzu refreshes disk usage about every 10 seconds. GPU availability depends on Windows performance counters or Linux driver support, including optional `nvidia-smi`.
- All four warning thresholds default to 90%. A reading at or above its threshold immediately sets a hot indicator. With five percentage points of hysteresis, a reading that reached 90% clears at 85% or below. In the example, disk usage clears at 80%.
- Use `enabled = false` under `[alerts]` to disable threshold indicators. The older `hold_secs` and `cooldown_secs` fields have no effect in 0.4.0. Scripts can still send explicit timed events.
- `overlay_secs` sets the host, browser, and Pulse event duration from 1 to 60 seconds. Bundled USB firmware times each event locally for six seconds.

## Expiry and preferences

The `[ttl_secs]` table maps key prefixes to lifetimes in seconds. Defining the table replaces the default map, so include the defaults you want to retain. The longest matching prefix wins for ordinary metrics. `"*"` supplies the fallback. Keep the `"progress."` lifetime longer than the 10-second refresh interval used by `suzu run`. `"badge."` sets the default lifetime for `suzu badge <name>` (600 seconds by default) when `--ttl` is omitted.

Live readings, activities, badges, and the last 50 events stay in RAM. `suzu quiet on` changes the running session. For a persistent default or a per-display override, use `[keys]`. Replace the example chip ID with the one from `suzu list`.

```toml
[keys]
"cfg.quiet" = "0"
"@esp32-example/cfg.rotation" = "90"
"@esp32-example/cfg.brightness" = "128"
```

Values in `[keys]` are strings. Stored brightness uses the firmware's 0–255 scale. The dashboard displays a percentage. A device-specific value takes precedence over a global one. The browser stores its own appearance choices locally.

## Connections and devices

| Setting | Effect |
| --- | --- |
| `listen = "127.0.0.1:7899"` | Loopback only. For another port, pass the same address to clients, for example `suzu --host 127.0.0.1:7900 state`. |
| `ignored_ports = ["COM7"]` | Exclude a port from normal discovery. Use the exact port name on your system. |
| `auto_update = false` | Disable automatic firmware updates. `serve --no-auto-update` also disables them for that run. |
| `devices_dir = "/opt/my-boards"` | Add a directory of [board packs](bring-your-own-device.md). Use only firmware you trust. |

`suzu serve --no-ui` disables the web dashboard while retaining the local API. For remote viewing, `suzu pulse user@server` uses your installed SSH client in batch mode. Configure non-interactive SSH access and run Suzu on the remote machine first.

[Back to Suzu](../README.md) · [API and protocol](protocol.md) · [Upgrade notes](compatibility.md)
