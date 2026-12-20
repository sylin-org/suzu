# Suzu — Agent Guidance

Suzu is a tiny, loopback-only presence display service built as a 5-context DDD monolith in Rust plus native C++ firmware for supported USB displays.

## Workspace Map (Read Only What You Own)

- `DESIGN.md` / `docs/protocol.md` / `docs/bring-your-own-device.md` — architecture, wire/HTTP protocol, and agent board-onboarding playbook.
- `devices/<board-id>/` — per-board `board.toml` + prebuilt firmware binary (auto-embedded by `crates/suzu/build.rs`; same layout works as local runtime overlay).
- `crates/suzu/src/` — single Rust binary with five strictly acyclic contexts:
  - `snapshot/` — pure sync domain core (`watch<Arc<Snapshot>>`), zero I/O.
  - `sensor/` — host OS metrics (`sys.*`) → writes to `snapshot`.
  - `ingest/` — loopback `/api/v1/*`, optional static `/app/*`, command parser, MCP → `snapshot` + `device`.
  - `device/` — manifest, USB discovery, silicon-fingerprinted flashing, active handlers (serial, SSE, `suzu pulse`), zero deps on other domains.
  - `composer/` — watches `snapshot`, dispatches rate-quantized deltas to active `device` handlers.
- `crates/suzu/ui/` — embedded zero-build static `/app/*` web app.
- `firmware/` — native C++ (PlatformIO) board firmwares + shared `suzu_core/`.
- **Do NOT read or search `harvest/`, `backups/`, `captures/`, or `.ignore/`** unless explicitly asked to harvest a specific reference file.

## Universal Invariants

- **Strict DDD DAG:** Enforced by `crates/suzu/tests/architecture.rs`. Keep contexts decoupled via plain structs and `watch`/`mpsc` channels — no internal event bus.
- **No database:** Live metrics, timed overlays, and the 50-event ring are RAM-only. Only user setup choices persist in optional `suzu.toml` (atomic write-then-rename). Devices store nothing in flash during normal operation.
- **Loopback only (`127.0.0.1:7899`):** Bind HTTP before touching serial ports.
- **Timed overlays only:** No sticky/stuck alerts.
- **Hardware safety:** Normal tests must never enumerate, open, or write serial ports. Never stop running services or flash hardware without explicit user approval.
