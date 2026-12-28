# Suzu architecture and design

## 1. Purpose

Suzu gives a computer a visible status display, even on a headless server with no setup. Looking at a USB display, `suzu pulse`, or the local web app should tell you how the machine is doing, what it is working on, and whether anything needs attention.

Does this change help Suzu communicate state, or does it give Suzu another job? Use that question to decide what belongs in the core. The [roadmap](ROADMAP.md) applies it to planned work.

### Design principles

1. One responsibility. Suzu samples basic host metrics, accepts reports, and renders them on displays it manages. A backup tool owns scheduling, retries, and recovery; Suzu only shows the backup's progress and announces the result. The same boundary applies to builds, agents, and home automation.
2. Self-contained and offline. One native executable carries the web app, board definitions, and official firmware. Once downloaded, it must work with the network disconnected: no accounts, cloud services, phone-home analytics, remote assets, external update checks, or required companion processes. Firmware updates come from local images only.
3. Local control. The host owns its data and settings, and HTTP stays on loopback. Remote viewing goes through your own SSH connection, with no public listener, relay, or hosted control plane.
4. Simple composition. Producers report metrics, activity, status badges, and timed events through the [local interfaces](docs/protocol.md). Tool-specific parsing, credentials, and lifecycle hooks belong with the producer. Prefer a short example built on existing commands over a built-in integration.
5. Ephemeral by default. Live state and recent events stay bounded in RAM. Activity and badges expire if a producer stops renewing them. Only user choices persist on disk; history, audit logs, and job queues belong with their owners.
6. Hardware independence. Displays declare what they can show through capabilities, while layout, animation, and board-specific drawing stay in the display implementation. A terminal, a browser, and a 5×5 LED matrix each present the same state in whatever form fits the screen.
7. Restraint with interruptions. Highlight hot readings in place, let higher-severity events preempt lower ones, and return to normal monitoring automatically. Displays also dim in quiet mode and switch to an idle animation when the host disconnects.

### Dependency boundary

The native release should work on a clean host with only loopback networking. Local monitoring, command input, Pulse, the web UI, and bundled boards must run without installing a language runtime, database, broker, or vendor SDK. USB displays are optional.

Build and packaging tools stay outside the running service. Optional features can call existing host tools such as `ssh` for a tunnel or `nvidia-smi` for an NVIDIA GPU reading; if a tool is absent, only that feature degrades. Never download a missing tool at runtime.

## 2. Five bounded contexts

Sources write current state and timed events into an in-memory snapshot. The composer filters and rate-limits updates for each serial display, while Pulse and the browser subscribe to snapshot and inventory updates over loopback SSE.

```text
                ┌──────────────┐
                │   snapshot   │  pure sync core (zero I/O)
                └──────▲───────┘
            writes     │     watches
       ┌───────────────┼───────────────┐
       │               │               │
 ┌─────┴─────┐   ┌─────┴─────┐   ┌─────┴──────┐
 │  sensor   │   │  ingest   │   │  composer  │
 └───────────┘   └─────┬─────┘   └─────┬──────┘
                       │ setup/        │ DeviceFrame
                       │ list/id/flash ▼
                       └────────►┌──────────┐
                                 │  device  │
                                 └──────────┘
```

| Context | Depends on | Owns |
| --- | --- | --- |
| `snapshot` | *(none)* | `Snapshot` assembly, prefix TTLs, up to 32 expiring activities and 8 status badges, timed severity-aware overlay, 50-event ring, per-device `@chip-id/` config, `watch<Arc<Snapshot>>`. |
| `sensor` | `snapshot` | Primed 1 Hz host telemetry capture (CPU, RAM, disk, Windows PDH GPU, Linux AMD/DRM sysfs and NVIDIA `nvidia-smi` GPU) written to `sys.*`, plus immediate `sys.hot` indicators with hysteresis. The monitored filesystem is configurable. |
| `device` | *(none)* | `devices/*/board.toml` manifest and runtime `devices/` overlays, USB discovery (including FreeBSD `sysctl` metadata) and port status tracking, silicon-fingerprinted ESP SLIP and RP2040 UF2 flashing (delegating through running `suzu serve` when active), confirmed-device auto-update, port leases, and active device handlers (USB serial, SSE virtual streams, local/SSH `suzu pulse`). |
| `composer` | `snapshot`, `device` | Watches `Snapshot` and active `DeviceHandle`s; handles per-device `hz` rate quantization, `want` prefix filtering, `@chip-id/` config resolution, delta diffing, per-display entry and UTF-8 byte budgets, immediate wake on new overlay `seq`, and graceful `bye`. |
| `ingest` | `snapshot`, `device` | Loopback-only HTTP server split into `/api/v1/*` (`info`, `state`, `log`, `devices`, SSE `events`, `cmd`, `id`/`identify`, `config`, `flash`) and optional static Sylin Night-Garden `/app/*` (`--no-ui`), unified command parser, and stdio MCP (`suzu mcp`). |

`crates/suzu/tests/architecture.rs` enforces these boundaries in tests. Contexts communicate through plain structs and `watch`/`mpsc` channels instead of an internal event bus.

## 3. Core decisions

### No database

Live metrics, activities, badges, overlays, and the 50-event ring stay strictly in RAM. Richer clients (`suzu pulse`, `/app/`) keep their own small in-memory ring buffers for sparklines. Only user setup choices (rotation, brightness, face, quiet, ignored ports, `auto_update`, `[alerts]`), including changes made with physical hardware buttons via upstream `cfg` lines, persist in an optional `suzu.toml` using atomic write-then-rename.

### Portable installation

Linux builds use pure-Rust `/sys/class/tty` USB enumeration without `libudev`, distributed as static musl binaries (`x86_64`, `i686`, `aarch64`). Supported systems include Alpine, Debian, Ubuntu, Arch, Fedora, NixOS, immutable OSTree hosts with SELinux, FreeBSD (`sysctl` USB discovery and `rc.d`), Windows, and macOS. `suzu install` embeds its setup templates (`60-suzu.rules` with `ID_MM_DEVICE_IGNORE`, hardened `suzu@.service` with writable `StateDirectory=suzu/%i`, OpenRC and runit scripts, FreeBSD `rc.d` script, macOS LaunchAgent, native Windows Service `Suzu` via `--service`, and Windows user-profile install) and prints its plan before requesting elevation.

### Loopback-only security

`suzu serve` binds `127.0.0.1:7899` before opening any serial port (which also acts as a single-instance guard) and checks `Origin` on mutating endpoints to block browser CSRF.

### Timed overlays only

Events (`info`, `ok`, `warn`, `error`) take over the monitor view for a few seconds and then return to normal telemetry, so alerts cannot get stuck. Higher or equal severity preempts an active overlay, while lower severity never clobbers an active error.

### Activity as a report

A producer supplies an ID, a label, a running or waiting state, and an optional percentage. Waiting beats running, with the newest update breaking ties, and reports expire after 30 seconds by default. Pulse and the browser read the structured activity directly, while serial displays receive ordinary `progress.*` keys within their advertised limits. See the [protocol](docs/protocol.md) for face-specific behavior.

### Status badges

A producer chooses what an icon means. The snapshot holds up to eight distinct badges in insertion order. Each badge expires after ten minutes by default. Repeating `badge <name>` restarts its timer without changing the order, interrupting the display, or adding an event. The producer can remove a badge early with `badge <name> off`.

Pulse and the dashboard receive the names and remaining lifetimes. Serial displays receive a single `badge.active` entry containing the names. Each face decides how many badges fit and how to handle overflow.

### Three RAM-only device states

1. Unnamed Idle: fresh power-on with ambient animation and no server name.
2. Monitor (with timed overlays): live host metrics and hostname, with smooth marquee scrolling for long names and subtle pixel-orbit on OLEDs for burn-in protection.
3. Named Idle: entered immediately on a graceful `bye` or after 30 s of host silence while USB stays powered. Metrics drop and ambient idle resumes while the hostname and display preferences stay in RAM until power loss or unplug.

### Embedded boards, runtime overlays, and device overrides

Each board lives in `devices/<board-id>/` (`board.toml` plus firmware binary) and is picked up automatically by `crates/suzu/build.rs` with no Rust edits. The same folder layout works as a runtime overlay (`~/.config/suzu/devices/`, `%APPDATA%\suzu\devices\`, `/etc/suzu/devices/`, or `--devices-dir`), so custom boards run immediately without recompiling Suzu. Fields reported in a device's `hi` line override manifest defaults.

### Safe onboarding, silicon fingerprinting, and confirmed auto-update

- The daemon waits for a valid `hi` before considering a display for automatic updates. Use `suzu setup`, `suzu setup auto`, or Flash in `/app/` for first-time provisioning.
- Before erasing or writing flash, Suzu checks target compatibility (`READ_REG` chip magic on ESP8266/ESP32 inside one ROM session, or `INFO_UF2.TXT` on RP2040). When switching an RP2040 from serial to bootloader mode, existing mounts are excluded and ambiguous new volumes are rejected. Chip family alone cannot confirm display wiring.
- Confirmed ESP displays that send a valid `hi` with an older numeric firmware version than the active manifest auto-update hands-free, serialized through a global `flash_lock`, an exclusive `PortLease`, and a one-shot per-`(chip_id, target_version)` claim. Disable this with `--no-auto-update` or `auto_update = false`.

The blocking updater owns its permit and lease through the last device operation, even after the caller disconnects. The service rechecks the session generation and the ESP factory MAC suffix. RP2040 updates require manual selection because a BOOTSEL volume cannot establish the same unit identity. The service records a transfer as confirmed only after a new greeting matches the expected chip, board and version within 30 seconds.

### Cross-platform serial hygiene

On open, Windows keeps `DTR` low (`dtr_on_open(false)`), while Unix/Linux clears `RTS` *before* `DTR` after `open()` so CH340 and NodeMCU auto-reset circuits are not held in reset.

### Native firmware

Official boards run native C++17 (PlatformIO) sharing zero-allocation `firmware/suzu_core/` and ProFont bitmaps (`firmware/suzu_fonts/`). Radios are disabled or stripped (`ESP8266WiFi` force-slept on ESP8266; `<WiFi.h>` omitted and Bluetooth controller released on ESP32). Release builds embed one `.bin` or `.uf2` per board (overridable with `--firmware-dir` during development), while the wire protocol stays plain UTF-8 text so DIY displays in any language work too.
