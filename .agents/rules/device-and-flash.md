---
trigger: glob
globs: "crates/suzu/src/device/**/*.rs,boards.toml"
description: "Device context boundaries, wire protocol, hi-first safety, and silicon-fingerprinted flashing."
---

# Device & Provisioning Rules

- **Strict isolation:** `device` must never import `snapshot`, `sensor`, `ingest`, or `composer`. Virtual consumers like `pulse.rs` speak the public HTTP/SSE JSON payloads directly.
- **Manifest + `hi` override:** `boards.toml` supplies default `want`, `hz`, `max`, and `faces`. Any values reported by the device in `hi <chip-id> <board> <fw-ver> [key=val...]` override manifest defaults.
- **Passive safety:** Open allowlisted USB ports with `dtr_on_open(false)`, respect `ignored_ports`, and never transmit a byte on a serial port before receiving a valid `hi` (except during explicit user-confirmed `suzu setup` flashing).
- **Mandatory silicon fingerprinting before flashing:**
  - Never rush to flash a new/non-Suzu device without user confirmation (`suzu setup` or explicit `suzu setup auto`).
  - Verify actual silicon identity before erasing a single sector: ESP ROM `READ_REG(0x40001000)` chip magic (`0xfff0c101` ESP8266, `0x00f01d83` ESP32) or RP2040 `INFO_UF2.TXT` (`RPI-RP2`). Abort loudly on mismatch.
- **UTF-8 line fitting:** Outgoing wire lines must never exceed `max_line` bytes (including `\n`), truncating strictly on UTF-8 character boundaries.
