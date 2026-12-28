# Configure Suzu

`suzu serve` works with no configuration file at all. When `suzu.toml` is present, the service reads it at startup (syntax errors, wrong types, or non-loopback `listen` addresses fail startup fast; unknown keys are ignored). Device changes from the dashboard or physical buttons take effect right away.

## Find the active file

Open [service info](http://127.0.0.1:7899/api/v1/info) on the host and check `config_path` and `config_exists`. Passing `suzu serve --config PATH` overrides the default paths below.

| How Suzu starts | Default file |
| --- | --- |
| Windows user | `%APPDATA%\suzu\suzu.toml` |
| Windows service (`Suzu`) | `C:\ProgramData\Suzu\suzu.toml` |
| Unix user, including macOS | `$XDG_CONFIG_HOME/suzu/suzu.toml` or `~/.config/suzu/suzu.toml` |
| Linux systemd unit `suzu@<user>.service` | `/var/lib/suzu/<user>/suzu.toml` |
| Linux OpenRC or runit service | `/var/lib/suzu/suzu.toml` |
| FreeBSD rc.d service | `/var/db/suzu/suzu.toml` |

The dashboard and physical buttons patch the selected entries in the latest TOML file. Unrelated manual edits and comments survive. Suzu compares edited settings with the last saved values and reports a conflict if the same field changed on disk. Suzu can create a first config file. If a previously loaded or saved file disappears, it reports a save error and keeps the change in RAM. Successful saves write a temporary file next to the original and publish it atomically. Restart to load manual changes. On a read-only config directory, dashboard edits still apply in RAM and return HTTP `500` (`applied: true`, `saved: false`), while physical button presses apply in RAM and log the save error to stderr.

## Example

This config gives a Linux storage server a short display name, watches `/data`, and keeps automatic firmware updates enabled. Keep top-level options above the table headings.

```toml
host_name = "archive"
disk_mount = "/data"
auto_update = true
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

## Disk selection

Set `disk_mount` to a mount point. On Windows, a TOML literal such as `disk_mount = 'D:\'` keeps the trailing backslash intact. The default is the Windows system drive, `/var` on Linux OSTree hosts, or `/` on other Unix systems.

**Explicit mount in 0.6.** Suzu reports only the requested filesystem. If the mount disappears or reports zero total size, Suzu removes `sys.disk` on the next disk refresh and the dashboard Status page reports the missing reading. Sampling resumes when the mount returns. This applies even if you explicitly select the default path.

**Automatic selection.** Omit `disk_mount` or leave it blank to use the OS default and enable these fallbacks. The 0.5.0 release also uses them for explicit mounts.

- **Missing mount or zero total size.** Suzu picks the largest filesystem by total size, excluding image filesystems if possible. If only images are available, it uses the largest one.
- **Image mounted at `/` with no free space.** When monitoring `/`, Suzu tries `/var`, `/sysroot`, then `/home`, skipping image filesystems. It then tries the largest non-image filesystem. If none is available, it keeps `/`.

Suzu treats `overlay`, `overlayfs`, `composefs`, `squashfs`, `erofs` and `iso9660` as image filesystems. The `disk_mount` field in `/api/v1/info` shows the requested path or the OS default, even when automatic selection uses a fallback.

## Readings and alerts

- `sample_ms` defaults to 1000 and is clamped to 250 to 60000 milliseconds. Suzu refreshes disk usage roughly every 10 seconds. Development builds on Linux also refresh after block device events. GPU readings depend on Windows performance counters or Linux driver support, including optional `nvidia-smi`.
- The sample interval must be shorter than each effective system metric TTL. With alerts enabled, each threshold must be 1–100 and greater than the hysteresis setting. All four thresholds default to 90%. Once a reading hits or passes its threshold, it immediately sets a hot indicator. With 5 percentage points of hysteresis, a 90% threshold clears at 85% or below (in the example above, disk usage clears at 80%).
- Set `enabled = false` under `[alerts]` to disable threshold indicators. The older `hold_secs` and `cooldown_secs` fields still parse but have had no effect since 0.4.0; scripts can still send explicit timed events.
- `overlay_secs` sets the event duration for the host, browser, and Pulse from 1 to 60 seconds. Current USB firmware receives the time remaining. Older firmware displays each event for 6 seconds.

## Expiry and preferences

The `[ttl_secs]` table maps key prefixes to lifetimes in seconds (each value is clamped to 1 to 86400 seconds). Defining `[ttl_secs]` replaces the default map (`"sys." = 10`, `"progress." = 30`, `"badge." = 600`, `"*" = 3600`), so include any defaults you want to keep. `cfg.*` and `host.name` are always permanent regardless of `[ttl_secs]`.

- Regular `set` metrics use the longest matching prefix (with `"*"` as fallback, defaulting to 3600 s).
- `progress` activities read only the exact `"progress."` key (default 30 s; sub-prefixes like `"progress.backup."` are not used). `suzu run` refreshes at one third of this lifetime, up to 10 seconds between reports.
- `badge` entries read only the exact `"badge."` key (default 600 s; sub-prefixes are not used). Each renewal resets that timer.

Live readings, activities, badges, and the last 50 events stay in RAM. `suzu quiet on` and `suzu set` only change the running session; for persistent defaults or per-display overrides, use `[keys]` with the chip ID from `suzu list`:

```toml
[keys]
"cfg.quiet" = "0"
"@esp32-example/cfg.rotation" = "90"
"@esp32-example/cfg.brightness" = "128"
"@esp32-example/cfg.face" = "spark"
```

All values in `[keys]` are strings:

- `cfg.quiet`: `"0"` or `"1"`
- `cfg.rotation`: `"0"`, `"90"`, `"180"`, or `"270"`
- `cfg.brightness`: `"0"` to `"255"` (raw firmware scale; the dashboard displays `0` to `100%`)
- `cfg.face`: a face ID supported by the board (`slate`, `aurora`, `spark`, `focus`, `lake`)

Device-specific `@<chip-id>/...` entries override global ones. Choose **Follow host** for quiet mode to remove the per-device setting. Dashboard changes and physical button presses save to `[keys]` automatically. The browser stores its own UI theme preferences locally.

## Connections and devices

| Setting | Effect |
| --- | --- |
| `listen = "127.0.0.1:7899"` | Loopback only (non-loopback addresses fail startup). If you change the port, pass the same address to clients via `suzu --host 127.0.0.1:7900 state`. |
| `ignored_ports = ["COM7"]` | Exclude ports from USB discovery. Matches the exact port name returned by the OS (case-insensitive on Windows like `COM7`, case-sensitive on Unix like `/dev/ttyUSB0` or `/dev/cuaU0`; symlinks such as `/dev/serial/by-id/...` are not resolved). |
| `auto_update = true` | Confirmed ESP displays install newer firmware by default. Set `false` to opt out or use `serve --no-auto-update` for one run. |
| `devices_dir = "/opt/my-boards"` | Load an extra directory of [board packs](bring-your-own-device.md). Only point this at firmware you trust. |

`suzu serve --no-ui` turns off `/app/*` while keeping `/api/v1/*` active (CLI-only flag; see [operations and security](operations.md) for passing flags to installed services). For remote viewing, `suzu pulse user@server` opens a non-interactive SSH local port forward (`-L`), so configure key-based SSH login, ensure `AllowTcpForwarding` is enabled on the remote host, and run `suzu serve` there first.

[Back to Suzu](../README.md) · [Operations and security](operations.md) · [API and protocol](protocol.md) · [Upgrade notes](compatibility.md)

## Startup keys and live preferences

The 512 stored keys include six reserved slots for `host.name`, `sys.cpu`, `sys.mem`, `sys.disk`, `sys.gpu` and `sys.hot`. The slots stay available when a sensor goes away. A file may contain up to 506 other keys. Replacing a key or removing one and adding another in a single patch needs no extra capacity. An oversized file fails startup with the required count. Remove unused seeds before restarting. Remove any `badge.active` seeds, including scoped ones. The daemon derives this field from active badges.

File seeds are permanent until replaced or deleted. Live writes follow the configured TTL rules. A global `host.name` value supplies the name in state, service information and display updates. Deleting it restores the configured host identity in all three views. A scoped name is a display alias.

HTTP changes and device-button changes use the same in-process writer. Pending button values coalesce by attachment and key. An old attachment loses its right to save when replaced. RAM application and file persistence have separate results. Each save uses an exclusive temporary sibling, syncs it and checks for intervening edits before publication. This is a single-writer design. A simultaneous external edit after the final comparison can still race replacement. Stop Suzu before editing the file externally when conflict exclusion matters.
