# Suzu — Architecture & Design

## 1. Purpose

Suzu gives a computer a visible presence, even on a headless server with no configuration. A glance at a USB display, `suzu pulse`, or the local web app should tell you how the machine is doing, what it is working on, and whether anything needs attention.

**Does this change help Suzu communicate state, or does it give Suzu another job?** Use that question to decide what belongs in the core. The [roadmap](ROADMAP.md) applies it to upcoming work.

### Design principles

1. **One responsibility.** Suzu samples basic host metrics, accepts reports, and presents them on displays it manages. A backup tool owns scheduling, retries, and recovery. Suzu can show the backup's progress and announce its outcome. The same boundary applies to builds, agents, and home automation.
2. **Self-contained and offline.** One native executable carries the web app, board definitions, and official firmware. Once obtained, it must work with the internet disconnected. No accounts, cloud services, phone-home analytics, remote assets, update checks against external services, or required companion processes. Firmware updates use locally available images.
3. **Local control.** The host owns its data and settings. HTTP stays on loopback. Users can opt into remote viewing through their own SSH connection. Suzu needs no public listener, relay, or hosted control plane.
4. **Simple composition.** Producers report metrics, activity, and timed events through the [local interfaces](docs/protocol.md). Keep tool-specific interpretation, credentials, and lifecycle hooks with the producer. Prefer a short example using existing commands over another built-in integration.
5. **Ephemeral by default.** Keep live state and recent events bounded in RAM. Give producer-reported activity an expiry so a crashed producer cannot leave a job running on screen forever. Persist only user choices. History, audit logs, and job queues belong with their owners.
6. **Hardware independence.** Describe what each display can show through capabilities. Keep layout, animation, and board-specific behavior in the display implementation. A terminal, a browser, and a tiny LED matrix should each communicate the same essential state in a form they can represent.
7. **Quiet by design.** Reserve interruptions for meaningful changes. Highlight hot readings in place, prioritize serious events, and return to the normal display automatically. Quiet mode and idle behavior are part of the experience.

### Dependency boundary

Test the native release on a clean host with only loopback networking available. Local monitoring, command input, Pulse, the web UI, and support for bundled boards must work without installing a language runtime, database, broker, or vendor SDK. USB displays are optional.

Build and distribution tools stay outside the running service. Existing optional features can use host tools such as `ssh` for a requested tunnel or `nvidia-smi` for a GPU reading. If a tool is absent, only that feature should be affected. Never download a missing tool at runtime.

## 2. Five Bounded Contexts (DDD Monolith)

Sources write current state and timed events to an in-memory snapshot. The composer filters and rate-limits updates for each serial display. Pulse and the browser subscribe to snapshot and inventory updates over loopback SSE.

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

| Context | Depends On | Owns |
| --- | --- | --- |
| `snapshot` | *(none)* | `Snapshot` assembly, prefix TTLs, up to 32 expiring activities, timed severity-aware overlay, 50-event ring, per-device `@chip-id/` config, `watch<Arc<Snapshot>>`. |
| `sensor` | `snapshot` | Primed 1 Hz host telemetry capture (CPU, RAM, disk, Windows PDH GPU, Linux AMD/DRM sysfs & NVIDIA `nvidia-smi` GPU) → `sys.*`, and immediate `sys.hot` indicators with hysteresis. The monitored filesystem is configurable. |
| `device` | *(none)* | `devices/*/board.toml` manifest + runtime `devices/` overlays, USB discovery (including FreeBSD `sysctl` metadata) and port status tracking, silicon-fingerprinted ESP SLIP & RP2040 UF2 flashing (delegating through running `suzu serve` when active), confirmed-device auto-update, port leases, active device handlers (USB serial, SSE virtual streams, `suzu pulse` local/SSH). |
| `composer` | `snapshot`, `device` | Watches `Snapshot` and active `DeviceHandle`s; per-device `hz` rate quantization, `want` prefix filtering, `@chip-id/` config resolution, delta diffing, per-display entry and UTF-8 byte budgets, immediate wake on new overlay `seq`, graceful `bye`. |
| `ingest` | `snapshot`, `device` | Loopback-only HTTP server cleanly split into `/api/v1/*` (`info`, `state`, `log`, `devices`, SSE `events`, `cmd`, `id`/`identify`, `config`, `flash`) and optional static Sylin Night-Garden `/app/*` (`--no-ui`), unified command parser, stdio MCP (`suzu mcp`). |

Context boundaries are mechanically enforced by `crates/suzu/tests/architecture.rs`. Contexts communicate via plain structs and `watch`/`mpsc` channels — no internal event bus.

## 3. Core Decisions

- **No database:** Live metrics, activities, overlays, and the 50-event ring are strictly RAM-only. Rich consumers (`suzu pulse`, `/app/`) maintain their own tiny in-memory ring buffers for sparklines. Only user setup choices (rotation, brightness, face, quiet, ignored ports, `auto_update`, `[alerts]`) — including changes initiated from physical hardware buttons via upstream `cfg` lines — persist in an optional human-readable `suzu.toml` via atomic write-then-rename.
- **Portable installation.** Linux builds use pure-Rust `/sys/class/tty` USB enumeration without `libudev` and static musl binaries (`x86_64`, `i686`, `aarch64`). Supported systems include Alpine, Debian, Ubuntu, Arch, Fedora, NixOS, immutable OSTree hosts with SELinux, FreeBSD (`sysctl` USB discovery + `rc.d`), Windows, and macOS. `suzu install` embeds setup templates (`60-suzu.rules` with `ID_MM_DEVICE_IGNORE`, hardened `suzu@.service` with writable `StateDirectory=suzu/%i`, OpenRC and runit scripts, FreeBSD `rc.d` script, macOS LaunchAgent, and Windows user-profile install) and explains its plan before requesting elevation.
- **Loopback-only security:** `suzu serve` binds `127.0.0.1:7899` before opening any serial port (single-instance guard) and validates `Origin` on mutating endpoints to block browser CSRF.
- **Timed overlays only:** Events (`info`, `ok`, `warn`, `error`) override monitor mode for a few seconds and return cleanly. Higher or equal severity preempts an active overlay; lower severity never clobbers an active error. No stuck alerts.
- **Activity is a report.** A producer supplies an ID, label, running or waiting state, and optional percentage. Waiting wins over running, then the newest update wins. Reports expire after 30 seconds by default. Pulse and the browser read the structured activity. Serial displays receive ordinary `progress.*` keys within their advertised limits. See the [protocol](docs/protocol.md) for face-specific behavior.
- **Three RAM-only device states:**
  1. **Unnamed Idle:** Fresh power-on, ambient animation, no server name.
  2. **Monitor (+ Timed Overlay):** Live host metrics + hostname (pixel-smooth marquee for long names, subtle pixel-orbit on OLEDs for burn-in protection).
  3. **Named Idle:** Entered immediately on graceful `bye` or after 30 s host silence while USB remains powered — drops metrics and shows ambient idle while retaining `host.name` in RAM until power loss or unplug.
- **Embedded `devices/` + runtime overlays + device overrides:** Each board lives in `devices/<board-id>/` (`board.toml` + firmware binary), auto-discovered by `crates/suzu/build.rs` with zero Rust edits. The exact same folder layout works as a runtime overlay (`~/.config/suzu/devices/`, `%APPDATA%\suzu\devices\`, `/etc/suzu/devices/`, or `--devices-dir`) so custom boards run immediately without recompiling Suzu. Fields reported in a device's `hi` line override manifest defaults.
- **Safe onboarding, silicon fingerprinting & confirmed auto-update:**
  - Never auto-flash an unknown or `candidate` port without user confirmation (`suzu setup`, explicit `suzu setup auto`, or `/app/` **Flash**).
  - Verify target compatibility (`READ_REG` chip magic on ESP8266/ESP32 inside a single ROM session; `INFO_UF2.TXT` on RP2040) before erasing or writing flash. When switching an RP2040 from serial to bootloader mode, exclude existing mounts and reject ambiguous new volumes. Chip family alone cannot confirm display wiring.
  - Confirmed Suzu devices that send a valid `hi` with an older numeric firmware version than the active manifest auto-update hands-free (serialized via a global `flash_lock`, exclusive `PortLease`, and one-shot per-`(chip_id, target_version)` claim; disable with `--no-auto-update` or `auto_update = false`).
- **Cross-platform serial hygiene:** On open, Windows keeps `DTR` low (`dtr_on_open(false)`), while Unix/Linux explicitly clears `RTS` *before* `DTR` after `open()` so CH340/NodeMCU auto-reset circuits are never held in reset.
- **Efficient native firmware:** Official boards run native C++17 (PlatformIO) sharing zero-allocation `firmware/suzu_core/` and pixel-exact ProFont bitmaps (`firmware/suzu_fonts/`). Radios are disabled/stripped (`ESP8266WiFi` force-slept on ESP8266; `<WiFi.h>` omitted completely and BT controller released on ESP32). One `.bin`/`.uf2` per board is embedded in release builds (with `--firmware-dir` dev override), while the wire protocol stays runtime-agnostic UTF-8 text so DIY devices in any language work too.
