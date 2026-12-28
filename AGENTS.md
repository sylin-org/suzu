# Suzu — Agent Guidance

Suzu is a tiny, loopback-only presence display service built as a 5-context DDD monolith in Rust plus native C++ firmware for supported USB displays.

## Scope and Design Rules

**Does this change help Suzu communicate state, or does it give Suzu another job?** Apply the [design principles](DESIGN.md) when choosing an implementation. The [roadmap](ROADMAP.md) describes proposed work. It does not authorize unrelated changes.

- Keep the core focused on host metrics, reported activity, timed events, display preferences, and the devices that present them. Leave scheduling, retries, workflow control, credentials, and provider-specific logic to external producers.
- Preserve a single native executable that works offline. Embed UI assets and official board packs. Do not add accounts, cloud calls, analytics, runtime downloads, remote assets, or required external services or runtimes.
- Prefer existing code and OS facilities. Justify new build or compiled dependencies against the cost in size, portability, and maintenance. Keep optional host tools optional and test the missing-tool case when changing those paths.
- Prefer a CLI, stdin, loopback HTTP, or stdio MCP example over adding an integration to the daemon. Keep the service independent of any particular producer.
- Bound live data and let stale activity expire. Preserve quiet mode, alert priority, and automatic return to monitoring. Keep board-specific rendering in firmware and respect each display's limits.
- Exercise changed host-to-display behavior with in-memory streams or firmware transcripts. Cover the smallest applicable display, a missing producer, or a disconnected client where relevant.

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
- **Hardware safety:** Normal tests must never enumerate, open, or write serial ports. Agents may restart Suzu as needed for deployment and maintenance. Automatic firmware updates are the default for confirmed ESP displays. Leave them enabled during deployment unless the user or configuration opts out. Preserve target and firmware verification. Stopping unrelated services requires explicit user approval.
