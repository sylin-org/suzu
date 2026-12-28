# Compatibility and upgrades

Run `suzu --version` to check the host version and `suzu boards` to see which packs the CLI finds. If the service uses a different binary or extra overlay directories, check `boards` in [service info](http://127.0.0.1:7899/api/v1/info) for its firmware versions and sources.

## Release and development builds

The [0.5.0 release](https://github.com/sylin-org/suzu/releases/tag/v0.5.0) and the current `0.6.0-rc.3` checkout have different command and firmware support. Use `suzu --version` for the CLI and `/api/v1/info` for the running service. The development `suzu doctor` compares both. Earlier post-release checkouts also reported `0.5.0`, so check the embedded firmware when identifying those builds.

| Board | Tagged `v0.5.0` | `0.6.0-rc.3` |
| --- | --- | --- |
| `esp8266-oled` | `0.1.6` | `0.1.8` |
| `esp32-tdisplay` | `0.1.9` | `0.1.11` |
| `rp2040-matrix` | `0.1.2` | `0.1.3` |

When moving from 0.5.0 to 0.6, check these changes.

- **Wrapped commands.** Upgrade the CLI and service together. Each wrapper sends its own owner ID and label to `POST /api/v1/run` at an interval based on the activity lifetime. A 0.5.0 daemon lacks that route. Child commands still execute in either case.
- **Software-only sessions.** Start `suzu serve --no-serial` to skip serial discovery and disable firmware writes through that instance. The service reports effective `serial_enabled` and `auto_update` alongside `configured_auto_update`.
- **Streaming clients.** Cache the last `log` event. A new connection gets the full ring, then updates arrive only when events change. Web and Pulse sessions still appear in the device inventory.
- **Progress.** A live activity owns the five standard `progress.*` fields, including scoped overrides. Older raw values become visible again after the activity ends if they are still live.
- **Device preferences.** Send only recognized fields in a nonempty patch. Faces use the same token format as the serial protocol. Invalid patches leave both memory and the file unchanged. A save failure still reports whether the update took effect in RAM.
- **GPU sampling.** When a previously reporting GPU disappears, its sensor reading clears on the next unsuccessful sample.
- **Disk selection.** A missing explicit `disk_mount` now withdraws `sys.disk` until it returns. Omit `disk_mount` for automatic selection and fallback.
- **Badges.** Remove per-command `--ttl` or `ttl=` overrides from scripts. Use `suzu badge lock` to activate or renew a badge. Set one shared lifetime with `"badge."` under `[ttl_secs]` in [configuration](configuration.md#expiry-and-preferences). The default is 600 seconds. The service now reserves `badge.active` for display updates.
- **FreeBSD.** For 0.5.0, install from source with `cargo install suzu --version 0.5.0`. The development branch adds a [FreeBSD x86-64 build target](building.md#release-builds) and npm launcher support. The launcher needs a matching binary in the GitHub release.

### Candidate verification

The `0.6.0-rc.2` upgrade checks covered Windows x86-64, FreeBSD amd64, Debian i686 and x86-64, and x86-64 installations of Alpine, Bluefin, CachyOS, NixOS, Omarchy, Pop!_OS, Ubuntu and Void. Checks included service startup, host readings, version reporting and display reconnection where attached. Automatic firmware updates were disabled during the checks.

On Guix System x86-64, a fresh install of the candidate ran under GNU Shepherd with an ESP8266 OLED. Checks covered the Guix user package, loopback web UI, host metrics, badge removal and progress completion. Automatic firmware updates were disabled.

The Linux ARM64 package passed archive and executable checks. Native ARM64 execution and visual checks on a physical Lake remain open. The serial tests exercise malformed greetings, snapshot repair, reconnects and shutdown in memory.

## Upgrading from 0.3.x / 0.4.x

Suzu still reads existing `suzu.toml` files; missing top-level fields fall back to defaults, unknown fields are ignored, and explicit warning thresholds stay in effect. Before upgrading, check which [configuration path](configuration.md#find-the-active-file) your service uses.

| Area | What to check |
| --- | --- |
| Disk | Set `disk_mount` to the exact mount point you want to monitor. [Disk selection](configuration.md#disk-selection) explains the defaults and what happens when the mount is missing or the root filesystem is an image. |
| Thresholds | Hot readings highlight immediately. CPU, RAM, disk, and GPU default to 90% and clear at 85% or below. Legacy `hold_secs` and `cooldown_secs` still parse, but do nothing. Send explicit `warn` or `ok` events if you want entries in the log. |
| Brightness | The dashboard and HTTP `brightness` use percentages (`0` to `100`), while stored `cfg.brightness` and HTTP `brightness_raw` use `0` to `255`. An existing raw value of `100` works out to about `39%`, so reapply your preferred percentage in `/app/` if needed. |
| Activity expiry | `progress` commands expire after 30 seconds by default. If you define a custom `[ttl_secs]` table, include `"progress." = 30` so raw `set progress.*` entries expire on the same schedule (`cfg.*` and `host.name` always remain permanent). |
| Status badges | Renew badges before they expire. The shared lifetime defaults to 600 seconds even if you omit `"badge."` from `[ttl_secs]`. Active badges use one `badge.active` entry on the wire. |
| Windows service | On Windows, `suzu install --service` installs a native Windows Service (`Suzu`, config at `C:\ProgramData\Suzu\suzu.toml`) that starts at boot with no console window. |
| Firmware auto-update | Confirmed ESP displays can update automatically when the active pack has a newer firmware version. Use manual setup for RP2040. To hold ESP updates while upgrading, set `auto_update = false` in `suzu.toml` before restarting or start with `suzu serve --no-auto-update`. |

### Upgrading an installed service

1. Download or build the new `suzu` binary (see [verifying release downloads](operations.md#verifying-release-downloads)).
2. Stop the running service, replace the binary (or re-run `suzu install` from the new binary to also refresh unit files and `60-suzu.rules`; `suzu.toml` is preserved), and start the service again.
3. Verify with `suzu --version`, `suzu state`, and `suzu list`.

### Migrating Windows per-user install to native Windows Service

If you previously ran Suzu per-user (or via the `SuzuServe` logon Scheduled Task created by `packaging/windows/install.ps1`) and want the native Windows Service:

1. Stop any running `suzu serve` instance and remove the old `SuzuServe` Scheduled Task (if present) so two instances do not compete for `127.0.0.1:7899`:
   ```powershell
   Unregister-ScheduledTask -TaskName SuzuServe -Confirm:$false
   ```
2. Run `suzu install --service` (elevates via UAC). If `C:\ProgramData\Suzu\suzu.toml` does not exist yet and `%APPDATA%\suzu\suzu.toml` does, `suzu install --service` copies your existing config over automatically.
3. Verify with `suzu doctor` and `suzu list`.

### Rollback expectations

- Config files: if you roll back to a 0.4.x binary after 0.5.0 rewrote `suzu.toml`, 0.4.x ignores unknown keys and reads `[keys]` and `[alerts]` normally. Remove `"badge."` from `[ttl_secs]` only if you want to tidy up; older versions tolerate extra entries in `[ttl_secs]`.
- Both sets of firmware in the [version table](#release-and-development-builds) use serial v1. A 0.4.x host omits `badge.active`. You can keep the newer firmware when rolling back the host because automatic updates never downgrade a board.

## Command exit status

Run `suzu --help` and `suzu <command> --help` to see the options in your binary. Direct client commands (`state`, `log`, `list`, `progress`, `badge`, `ok`, `set`, `-`) need a reachable daemon and exit `1` on connection errors or HTTP `>= 400`. `boards` and `validate` work standalone; `validate` exits `0` only if every selected pack passes. With `--simulate`, validation also fails if a transcript exceeds a board’s budgets.

The following options are available in the current source build. Check the relevant `--help` when upgrading from a packaged candidate with the same version string.

| Command | Exit 0 | Exit 1 |
| --- | --- | --- |
| `suzu health` | The service returns usable information, including when versions differ | Connection or HTTP error, timeout or invalid service information |
| `suzu doctor` | No failed checks, including when an unreachable service produces a warning | At least one failed check |
| `suzu doctor --check` | The service check succeeds and there are no failures | The service check does not succeed or any check fails |
| `suzu pulse --demo` | Quit the offline walkthrough with `q`, Esc or Ctrl+C | Terminal setup, input or drawing error |

`--json` preserves these exit codes on `health` and `doctor`. `suzu pulse --demo` takes no target. A conflicting target is a CLI usage error (exit 2).

`suzu run <key> -- <command…>` still starts the child command even if the service is unreachable (staying silent on stderr). Its exit status maps as follows:

| Child result | Suzu exit status |
| --- | --- |
| Success | 0 |
| Code 1 to 255 | Same code |
| Positive code above 255 | 255 |
| Child terminated by a signal on Unix | `128 + signal number` (for example, `143` for `SIGTERM`) |
| Launch failure, negative code, or no available exit code or signal | 1 |

If a program relies on a wider exit range, run it directly and report progress separately. Suzu takes up to the first 48 UTF-8 bytes of the joined command and arguments as the activity label, so use explicit `suzu progress` calls whenever arguments contain private data.

## Local interfaces

### HTTP v1 and SSE

Clients should tolerate added fields and missing optional data. Use `POST /api/v1/devices/{id}/id` to identify a unit (the older `/identify` suffix remains an alias). Check both `applied` and `saved` when updating device settings.

### Serial v1

Current packs advertise `counted=1` and `evtms=1`. A host that understands them sends counted repair rows and the remaining alert lifetime. Legacy combinations keep the original snapshot and six-second event formats. Upgrade the service alongside the CLI to use owner-aware `suzu run` reporting and digest-checked setup. Both sides must support flash plans with target tokens and per-board digests. If a preview or verified request fails because the daemon is older, upgrade it before retrying. Setup never falls back to an unchecked request.

An older `hi` without optional capabilities falls back to manifest defaults. The host sends `progress.*`, `badge.active`, and `sys.hot` as ordinary keys, so older firmware can ignore unfamiliar keys. All three boards in the [0.5.0 bundle](#release-and-development-builds) display progress and badges alongside telemetry.

### Reconnects

On Unix, `SIGTERM` and `SIGINT` both start an orderly shutdown. The serial session sends one best-effort `bye`. A stalled dashboard cannot delay serial shutdown. Pulse retries a lost SSH tunnel with backoff up to 30 seconds, keeping the last hostname while clearing live readings.

A fresh connection receives a full snapshot. Displays clear readings on `bye` or after 30 seconds of silence, though a powered board keeps the hostname in RAM. The new packs also retain brightness, quiet mode, rotation and face until power loss or a host change.

### Board packs

The same folder layout works as a local overlay or a build input for supported transports. Check a pack from a source checkout with `cargo run --locked -- validate devices --firmware-src firmware` (source version checks require matching source files). Offline validation cannot verify physical wiring or how the image behaves on real hardware.

## Toward 1.0

Before 1.0, the plan is to keep existing v1 field names, types, and command semantics stable, document migrations for any breaking change, and test reconnects, older configs, and older firmware before each release. The [compatibility tests](../crates/suzu/tests/compatibility.rs) cover simulated serial sessions, local HTTP, and configuration migration, while physical board checks remain separate.

[Protocol reference](protocol.md) · [Operations and security](operations.md) · [Hardware guide](hardware.md) · [Back to Suzu](../README.md)
