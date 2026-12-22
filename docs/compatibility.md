# Suzu Local Interface Compatibility & Migration Policy

Suzu is a single-binary, offline, loopback-only presence display service. This document defines the stability and migration contract across all local interfaces as Suzu moves from `0.x` to `1.0`.

---

## 1. CLI Contract (`suzu`)

### Stable commands
- **Service & display:** `serve`, `demo`, `launch`, `pulse`, `install`, `doctor`
- **Hardware & board packs:** `boards`, `validate`, `list`, `setup`
- **Producers & inspection:** `progress`, `info`, `ok`, `warn`, `error`, `set`, `del`, `quiet`, `state`, `log`, `run`, `mcp`, `-`

### Exit code guarantees
- `0` — command succeeded (or `suzu validate` passed every board pack).
- Non-zero — invalid arguments, unreachable daemon (for direct client commands), or failed validation.
- **`suzu run <key> -- <cmd…>`:** always returns the wrapped `<cmd…>`'s exact exit code (or `127` if the executable cannot be spawned). If `suzu serve` is unreachable, `<cmd…>` still runs silently with zero stderr noise from Suzu.
- **Missing optional host tools:** Optional utilities (`nvidia-smi`, `rocm-smi`, `ssh`, `xdg-open`, `pio`, `udevadm`, `restorecon`) are never required for core operation. When absent, the affected optional capability degrades cleanly or prints an actionable hint without crashing `suzu serve`.

---

## 2. Loopback HTTP API (`/api/v1/*`) & SSE

- **Binding:** Strictly loopback (`127.0.0.1` / `::1`, default `127.0.0.1:7899`). Non-loopback listen addresses are rejected at startup.
- **Cross-origin protection:** All mutating `POST` routes require `Origin` to be either absent (native CLI, scripts, curl, MCP) or a parsed loopback origin (`http://127.0.0.1[:port]`, `http://localhost[:port]`, `http://[::1][:port]`). Prefix-spoofed origins like `http://localhost.evil.com` are rejected with `403`.
- **Additive JSON evolution:** New optional fields may be added to `GET /api/v1/info`, `GET /api/v1/state`, `GET /api/v1/log`, `GET /api/v1/devices`, and SSE `state`/`log`/`devices` payloads without breaking `/api/v1/*`. Existing field names and types remain stable throughout `v1`.
- **Canonical endpoints & aliases:**
  - `POST /api/v1/devices/{id}/id` is canonical (`POST /api/v1/devices/{id}/identify` remains supported as an alias).
  - `POST /api/v1/devices/{id}/config` accepts `brightness` (`0..=100` → `round(pct * 255 / 100)`) or `brightness_raw` (`0..=255`). If applying in RAM succeeds but writing `suzu.toml` fails, it responds with HTTP `500` and `{ applied: true, saved: false, error }`.

---

## 3. Serial Wire Protocol (v1)

- **Line framing:** Plain UTF-8 lines terminated by `\n` (`\r` ignored). Unknown verbs, unknown `hi` key=value overrides, empty lines, and overlong lines are silently ignored — allowing newer hosts and older firmwares (and vice versa) to interoperate safely.
- **Older firmware compatibility:**
  - Hosts never write to a port before receiving a valid `hi <chip-id> <board> <fw-ver>`.
  - Newer host features (`progress.*`, `sys.hot`) project onto ordinary `put`/`del` keys within each device's declared `want` prefixes and `max_entries` / `max_key` / `max_val` / `max_line` budget.
  - Confirmed devices running older firmware trigger hands-free auto-updates only when the embedded/overlaid `board.toml` version is strictly newer (semver comparison; Suzu never downgrades firmware).
- **Restart & reconnect behavior:**
  - On graceful `suzu serve` stop, the host sends `bye`; displays clear live metrics/overlays and enter `NamedIdle` (retaining `host.name` in RAM).
  - On unexpected host silence (`30 s`), displays also enter `NamedIdle` and emit `hi` every `2 s` until the host returns and sends a fresh atomic `snap … end`.
  - Devices remain 100% RAM-only during normal operation; unplugging or losing power resets to `UnnamedIdle`.

---

## 4. Board Packs (`devices/<board-id>/`)

- Every board pack is a self-contained folder with `board.toml` and its firmware image (`.bin` or `.uf2`).
- The exact same folder layout works both as a runtime overlay (`--devices-dir`, `<exe_dir>/devices/`, `~/.config/suzu/devices/`, `/etc/suzu/devices/`) and when embedded into the binary via `crates/suzu/build.rs`.
- Additive optional keys in `board.toml` (such as `default_max_entries`, `default_max_key`, `default_max_val`) default safely when omitted.
- Run `suzu validate <path>` to verify manifests, capabilities, binary headers, overlay loadability, and firmware source version agreement offline.

---

## 5. Configuration File (`suzu.toml`)

- **Optional & minimal:** `suzu.toml` is never required to start `suzu serve` and is only created lazily when a user saves a preference (atomic temp-file write + rename).
- **Migration expectations:**
  - All sections and keys use `#[serde(default)]`, so older `suzu.toml` files (e.g. from `0.2.x` / `0.3.x` without `auto_update`, `disk_mount`, or `progress.` TTL) continue loading cleanly with current defaults.
  - Legacy `[alerts]` keys (`hold_secs`, `cooldown_secs`) are preserved for backward-compatible parsing while `[alerts]` now drives immediate in-place hot-number blinking (`sys.hot`, default `90%` for CPU/RAM/Disk/GPU with `5%` hysteresis).
  - Changing defaults (such as alert thresholds from `95%` to `90%`) never overwrites explicit values already present in a user's `suzu.toml`.
