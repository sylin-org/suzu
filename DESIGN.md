# Suzu — Architecture & Design

## 1. Purpose

Suzu is a small, zero-config presence display service for computers (especially headless servers). Sources write current state and timed events to an in-memory snapshot; active displays — physical USB microcontrollers, the `suzu pulse` console face, or the `/app/*` web UI — receive rate-quantized updates matched to their capabilities.

## 2. Five Bounded Contexts (DDD Monolith)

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
| `snapshot` | *(none)* | `Snapshot` assembly, prefix TTLs, timed severity-aware overlay, 50-event ring, per-device `@chip-id/` config, `watch<Arc<Snapshot>>`. |
| `sensor` | `snapshot` | Primed 1 Hz host telemetry capture (CPU, RAM, disk, Windows PDH GPU, Linux AMD/DRM sysfs & NVIDIA `nvidia-smi` GPU) → `sys.*`, plus calm zero-config threshold nudges (`[alerts]`: sustained hold, hysteresis, cooldown, recovery). |
| `device` | *(none)* | `devices/*/board.toml` manifest + runtime `devices/` overlays, pure-Rust sysfs/Win32 USB discovery & busy/candidate/updating tracking, silicon-fingerprinted ESP SLIP & RP2040 UF2 flashing (delegating through running `suzu serve` when active), confirmed-device auto-update, port leases, active device handlers (USB serial, SSE virtual streams, `suzu pulse` local/SSH). |
| `composer` | `snapshot`, `device` | Watches `Snapshot` and active `DeviceHandle`s; per-device `hz` rate quantization, `want` prefix filtering, `@chip-id/` config resolution, delta diffing, UTF-8 `max` fitting, immediate wake on new overlay `seq`, graceful `bye`. |
| `ingest` | `snapshot`, `device` | Loopback-only HTTP server cleanly split into `/api/v1/*` (`info`, `state`, `log`, `devices`, SSE `events`, `cmd`, `identify`, `config`, `flash`) and optional static Sylin Night-Garden `/app/*` (`--no-ui`), unified command parser, stdio MCP (`suzu mcp`). |

Context boundaries are mechanically enforced by `crates/suzu/tests/architecture.rs`. Contexts communicate via plain structs and `watch`/`mpsc` channels — no internal event bus or trait soup.

## 3. Core Decisions

- **No database:** Live metrics, overlays, and the 50-event ring are strictly RAM-only. Rich consumers (`suzu pulse`, `/app/`) maintain their own tiny in-memory ring buffers for sparklines. Only user setup choices (rotation, brightness, face, quiet, ignored ports, `auto_update`, `[alerts]`) — including changes initiated from physical hardware buttons via upstream `cfg` lines — persist in an optional human-readable `suzu.toml` via atomic write-then-rename.
- **Zero-dependency portability & interactive host setup:** Linux builds use pure-Rust `/sys/class/tty` USB enumeration (no `libudev` C dependency) and ship as 100% static musl binaries (`x86_64`, `i686`, `aarch64`) that run identically across Alpine, Debian, Ubuntu, Arch, Fedora, and immutable/OSTree + SELinux hosts. `suzu install` embeds OS templates (`60-suzu.rules` with `ID_MM_DEVICE_IGNORE`, hardened `suzu@.service` with writable `StateDirectory=suzu/%i`, OpenRC init script, macOS LaunchAgent, and Windows user-profile install) and explains its plan before requesting elevation.
- **Loopback-only security:** `suzu serve` binds `127.0.0.1:7899` before opening any serial port (single-instance guard) and validates `Origin` on mutating endpoints to block browser CSRF.
- **Timed overlays only:** Events (`info`, `ok`, `warn`, `error`) override monitor mode for a few seconds and return cleanly. Higher or equal severity preempts an active overlay; lower severity never clobbers an active error. No stuck alerts.
- **Three RAM-only device states:**
  1. **Unnamed Idle:** Fresh power-on, ambient animation, no server name.
  2. **Monitor (+ Timed Overlay):** Live host metrics + hostname (pixel-smooth marquee for long names, subtle pixel-orbit on OLEDs for burn-in protection).
  3. **Named Idle:** Entered immediately on graceful `bye` or after 30 s host silence while USB remains powered — drops metrics and shows ambient idle while retaining `host.name` in RAM until power loss or unplug.
- **Embedded `devices/` + runtime overlays + device overrides:** Each board lives in `devices/<board-id>/` (`board.toml` + firmware binary), auto-discovered by `crates/suzu/build.rs` with zero Rust edits. The exact same folder layout works as a runtime overlay (`~/.config/suzu/devices/`, `%APPDATA%\suzu\devices\`, `/etc/suzu/devices/`, or `--devices-dir`) so custom boards run immediately without recompiling Suzu. Fields reported in a device's `hi` line override manifest defaults.
- **Safe onboarding, silicon fingerprinting & confirmed auto-update:**
  - Never auto-flash an unknown or `candidate` port without user confirmation (`suzu setup`, explicit `suzu setup auto`, or `/app/` **Flash**).
  - Always verify silicon identity (`READ_REG` chip magic on ESP8266/ESP32 inside a single ROM session; `INFO_UF2.TXT` on RP2040) before erasing or writing flash.
  - Confirmed Suzu devices that send a valid `hi` with an older semver than the embedded manifest auto-update hands-free (serialized via a global `flash_lock`, exclusive `PortLease`, and one-shot per-`(chip_id, target_version)` claim; disable with `--no-auto-update` or `auto_update = false`).
- **Cross-platform serial hygiene:** On open, Windows keeps `DTR` low (`dtr_on_open(false)`), while Unix/Linux explicitly clears `RTS` *before* `DTR` after `open()` so CH340/NodeMCU auto-reset circuits are never held in reset.
- **Efficient native firmware:** Official boards run native C++17 (PlatformIO) sharing zero-allocation `firmware/suzu_core/` and pixel-exact ProFont bitmaps (`firmware/suzu_fonts/`). Radios are disabled/stripped (`ESP8266WiFi` force-slept on ESP8266; `<WiFi.h>` omitted completely and BT controller released on ESP32). One `.bin`/`.uf2` per board is embedded in release builds (with `--firmware-dir` dev override), while the wire protocol stays runtime-agnostic UTF-8 text so DIY devices in any language work too.
