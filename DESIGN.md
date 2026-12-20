# Suzu — Architecture & Design

## 1. Purpose

Suzu is a small, zero-config presence display service for computers (especially headless servers). Sources write current state and timed events to an in-memory snapshot; active displays — physical USB microcontrollers, the `suzu pulse` console face, or the `/app/*` web UI — pull updates at the rate and capability level they can handle.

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
                       │ list/id       ▼
                       └────────►┌──────────┐
                                 │  device  │
                                 └──────────┘
```

| Context | Depends On | Owns |
| --- | --- | --- |
| `snapshot` | *(none)* | `Snapshot` assembly, prefix TTLs, timed severity-aware overlay, 50-event ring, per-device `@chip-id/` config, `watch<Arc<Snapshot>>`. |
| `sensor` | `snapshot` | Primed host telemetry capture (CPU, RAM, disk, Windows GPU PDH) → `sys.*`. |
| `device` | *(none)* | `boards.toml` manifest, USB discovery & busy/candidate tracking, silicon-fingerprinted flashing, port leases, active device handlers (USB serial, SSE virtual streams, `suzu pulse`). |
| `composer` | `snapshot`, `device` | Watches `Snapshot` and active `DeviceHandle`s; per-device `hz` rate quantization, `want` prefix filtering, `@chip-id/` config resolution, delta diffing, UTF-8 `max` fitting, immediate wake on new overlay `seq`, graceful `bye`. |
| `ingest` | `snapshot`, `device` | Loopback-only HTTP server cleanly split into `/api/v1/*` and optional static `/app/*` (`--no-ui`), unified command parser, stdio MCP (`suzu mcp`). |

Context boundaries are enforced by `tests/architecture.rs`. Contexts communicate with plain structs and `watch`/`mpsc` channels — no internal event bus or trait soup.

## 3. Core Decisions

- **No database:** Live metrics, overlays, and the 50-event ring are strictly RAM-only. Rich consumers (`suzu pulse`, `/app/`) maintain their own tiny in-memory ring buffers for sparklines/graphs. Only user setup choices (rotation, brightness, face, quiet, ignored ports) persist in an optional human-readable `suzu.toml` via atomic write-then-rename.
- **Loopback-only security:** `suzu serve` binds `127.0.0.1:7899` before opening any serial port (single-instance guard) and validates `Origin` on mutating endpoints to block browser CSRF.
- **Timed overlays only:** Events (`info`, `ok`, `warn`, `error`) override monitor mode for a few seconds and return cleanly. Higher or equal severity preempts an active overlay; lower severity never clobbers an active error. No stuck alerts.
- **Three RAM-only device states:**
  1. **Unnamed Idle:** Fresh power-on, ambient animation, no server name.
  2. **Monitor (+ Timed Overlay):** Live host metrics + hostname (gentle bounce-scroll for long names, subtle pixel-orbit on OLEDs for burn-in protection).
  3. **Named Idle:** Entered immediately on graceful `bye` or after 30 s host silence while USB remains powered — drops metrics and shows ambient idle while retaining `host.name` in RAM until power loss or unplug.
- **Embedded manifest + device overrides:** `boards.toml` defines supported boards, VID/PID hints, flash methods, silicon chip magic, and default capabilities (`want`, `hz`, `max`, `faces`). Fields reported in a device's `hi` line override manifest defaults.
- **Safe onboarding & silicon fingerprinting:** Never auto-flash an unknown device without user confirmation (`suzu setup`, or explicit `suzu setup auto`). Always verify silicon identity (`READ_REG` chip magic on ESP8266/ESP32; `INFO_UF2.TXT` on RP2040) before erasing or writing flash.
- **Efficient native firmware:** Official boards run native C++ (PlatformIO) sharing zero-allocation `firmware/suzu_core/`, with WiFi/BT disabled on boot, producing one `.bin`/`.uf2` per board embedded in release builds (with `--firmware-dir` dev override). The wire protocol remains runtime-agnostic UTF-8 text lines so DIY devices in any language work too.
