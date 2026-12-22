# Compatibility and upgrades

This guide describes Suzu **0.5.0** and the compatibility goals for 1.0. Check the installed version with `suzu --version`. See the [roadmap](../ROADMAP.md) for outstanding work.

## Upgrading from 0.3.x / 0.4.x

Suzu reads existing `suzu.toml` files. Missing top-level fields use defaults, and explicit warning thresholds remain in effect. Before upgrading, check the [configuration path](configuration.md#find-the-active-file) used by your service.

| Area | What to check |
| --- | --- |
| Disk | Suzu now requests the system drive or root filesystem by default. Set `disk_mount` to follow a specific volume. A missing mount falls back to the largest available filesystem. |
| Thresholds | Readings now highlight immediately. CPU, RAM, disk, and GPU default to 90%, clearing at 85% or below. Legacy `hold_secs` and `cooldown_secs` still parse but are inactive. Use explicit `warn` or `ok` events if you need messages in the log. |
| Brightness | The dashboard and HTTP `brightness` use percentages. Stored `cfg.brightness` and HTTP `brightness_raw` use 0–255. An existing raw value of 100 means about 39%. Reapply the desired percentage in the dashboard if needed. |
| Activity expiry | `progress` commands expire after 30 seconds by default. If you maintain a custom `[ttl_secs]` table, add `"progress." = 30` so raw `set progress.*` entries also expire promptly. |
| Status badges | `badge` commands expire after 600 seconds by default (`"badge." = 600`). Include `"badge."` if you override `[ttl_secs]`. Active badges project onto a single `badge.active` wire key. |
| Windows service | On Windows, `suzu install --service` installs a native Windows Service (`Suzu`, config at `C:\ProgramData\Suzu\suzu.toml`) that starts at boot without a console window. |
| Firmware | A confirmed board can update automatically from a newer local image. To inspect the installation first, set `auto_update = false` or start with `suzu serve --no-auto-update`. |

## Command exit status

Use `suzu --help` and `suzu <command> --help` for the exact options supported by your executable. Direct client commands such as `state` need a reachable daemon. `boards` and `validate` can run independently. `validate` exits successfully only if every selected pack passes.

`suzu run <key> -- <command…>` attempts to start the child even if the service is unreachable. Its current exit behavior is as follows.

| Child result | Suzu exit status |
| --- | --- |
| Success | 0 |
| Code 1–255 | Same code |
| Positive code above 255 | 255 |
| Launch failure, negative code, or no numeric status | 1 |

For a program that relies on a wider exit range, run it directly and report progress separately. Suzu uses up to the first 48 UTF-8 bytes of the joined command and arguments as a label. Use explicit progress messages when arguments contain private information.

## Local interfaces

- **HTTP v1 and SSE.** Clients should tolerate added fields and absent optional data. Use `POST /api/v1/devices/{id}/id` for identification. The previous `/identify` suffix remains an alias. Check both `applied` and `saved` when updating a device.
- **Serial v1.** An older `hi` without optional capabilities uses manifest defaults. The host sends `progress.*`, `badge.active`, and `sys.hot` as ordinary keys. Older firmware can ignore them. Official board firmwares render structured `progress.*` activity and curated status badges natively (ESP8266 OLED `0.1.7+`, ESP32 T-Display `0.1.10+`, RP2040 Matrix `0.1.2+`) without shrinking telemetry.
- **Reconnects.** A fresh connection gets a full snapshot. Displays clear readings on `bye` or after 30 seconds of silence. A powered board can retain the hostname until it loses power.
- **Board packs.** The same folder works as a local overlay or a build input for supported transports. Check it with `suzu validate devices --firmware-src firmware` from a checkout. Source version checks require matching source files. Validation cannot verify physical wiring or the image's behavior on a board.

## Toward 1.0

The goal is to preserve existing v1 field names, types, and command meanings, document migrations for incompatible changes, and exercise reconnects, old configurations, and older firmware before release. The [compatibility tests](../crates/suzu/tests/compatibility.rs) exercise simulated serial sessions, local HTTP, and configuration migration. Physical board checks are separate.

[Protocol reference](protocol.md) · [Board guide](bring-your-own-device.md) · [Back to Suzu](../README.md)
