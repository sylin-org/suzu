---
trigger: glob
globs: "crates/suzu/src/device/**/*.rs,devices/**/*.toml"
description: "Device context boundaries, wire protocol, hi-first safety, and silicon-fingerprinted flashing."
---

# Device & Provisioning Rules

- **Strict isolation:** `device` must never import `snapshot`, `sensor`, `ingest`, or `composer`. Virtual consumers like `pulse.rs` speak the public HTTP/SSE JSON payloads directly.
- **Manifest + runtime overlay + `hi` override:** `devices/*/board.toml` supplies compiled-in defaults (`want`, `hz`, `max`, `faces`), overlaid at runtime by local `devices/` directories (`<exe_dir>/devices`, `/etc/suzu/devices`, user config, `--devices-dir`). Any values reported by the device in `hi <chip-id> <board> <fw-ver> [key=val...]` override manifest defaults.
- **Passive safety:** On Windows open with `dtr_on_open(false)`; on Unix/Linux clear `RTS` *before* `DTR` after `open()` so CH340/NodeMCU boards are not held in reset. Respect `ignored_ports`, and never transmit a byte on a serial port before receiving a valid `hi` (except during setup or a verified firmware update).
- **Mandatory silicon fingerprinting before flashing:**
  - Confirmed ESP displays update automatically by default. Use setup or the dashboard for first-time provisioning. A USB bridge match alone cannot identify a board.
  - Verify actual silicon identity before erasing a single sector: ESP ROM `READ_REG(0x40001000)` chip magic or RP2040 `INFO_UF2.TXT`. Abort loudly on mismatch.
- **UTF-8 line fitting:** Outgoing wire lines must never exceed `max_line` bytes (including `\n`), truncating strictly on UTF-8 character boundaries.
