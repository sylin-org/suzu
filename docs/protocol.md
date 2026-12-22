# Suzu Wire & HTTP Protocol (v1)

Plain UTF-8 lines terminated by `\n` (`\r` ignored). Unknown verbs, empty lines, and malformed lines are silently ignored.

## 1. Device → Host (Serial)

```text
hi <chip-id> <board> <fw-ver> [hz=<n>] [max=<bytes>] [want=<p1,p2,...>] [faces=<f1,f2,...>]
cfg <rotation|face|brightness> <value>
log <text…>
```

- `hi` is emitted every **2 s** while in Idle (unnamed or named) and may be sent on boot or reconnect.
- `cfg` is optionally emitted by a live device when the user changes a preference directly on hardware (e.g. physical buttons cycling `cfg rotation 90` or `cfg face spark`). The host applies it as `@<chip-id>/cfg.<field>` and persists it atomically to `suzu.toml` so devices stay 100% RAM-only.
- `chip-id` is derived from silicon (e.g. `esp8266-a1b2c3`, `esp32-d4e5f6`, `rp2040-1234abcd`).
- `board` matches a `devices/*/board.toml` entry (`esp8266-oled`, `esp32-tdisplay`, `rp2040-matrix`) or `custom`.
- Optional `key=value` fields override `board.toml` defaults (`hz`, `max`, `want`, `faces`). Unknown fields are ignored.
- **Host rules:**
  - The host never writes to a serial port before receiving a valid `hi` (except during explicit user-confirmed flashing or confirmed-device auto-update).
  - On Unix/Linux, opening a TTY asserts both `DTR` and `RTS`; hosts must deassert `RTS` *before* `DTR` right after `open()` so NodeMCU/CH340 auto-reset circuits do not hold ESP chips in reset.

## 2. Host → Device (Serial)

| Line | Meaning |
| --- | --- |
| `snap` | Begin atomic full-state snapshot (clears staging buffer; abandoned if `end` does not arrive within 1 s). |
| `put <key> <value…>` | Set a key (into staging during `snap`, or directly onto live board otherwise). |
| `end` | Commit staging buffer atomically as the live board (keepalive + repairs dropped `del`s + prevents mid-sync tearing). |
| `del <key>` | Remove a key from the live board. |
| `evt <level> <key> [text…]` | Show a timed event overlay (`level` ∈ `info`, `ok`, `warn`, `error`) for ~6 s, then return to monitor mode. |
| `id` | Identify this physical unit for 3 s (visual blink/banner). |
| `bye` | Graceful host shutdown — immediately clear metrics/overlays and enter **Named Idle** (keeping `host.name` in RAM). |
| `boot` | *(Optional, RP2040)* Reboot into USB bootloader (`RPI-RP2`) for hands-free UF2 updates. |

## 3. Fitting, Scoping & Config Keys

- The composer strips `@<chip-id>/` scopes when delivering to the matching device, with scoped keys overriding unscoped keys of the same name.
- Every outgoing snapshot and delta applies the same display-limit budget: `max_entries` (default `16`, matching `suzu_core`'s `SUZU_MAX_ENTRIES`), `max_key` (`32` bytes), `max_val` (`64` bytes), and `max_line` (e.g. `128` bytes, truncating values on a UTF-8 boundary). When oversubscribed, slots are reserved in priority order (`cfg.*` → `host.name` → `sys.cpu`/`sys.mem`/`sys.disk`/`sys.gpu`/`sys.hot` → `progress.*` → optional keys) so essential readings are never dropped.
- Full snapshots (`snap` … `put` … `end`) are sent on connect and every **10 s** as keepalive and repair.
- Standard configuration keys (`cfg.*`, never expire):
  - `cfg.rotation` — `0`, `90`, `180`, or `270` (or `0`–`3`)
  - `cfg.brightness` — `0`–`255` (`0` turns OLED off; `cfg.quiet=1` caps brightness to ~20%). The HTTP `/config` endpoint converts UI percentages `0..=100` to `0..=255` via `round(pct * 255 / 100)` (`0 -> 0`, `50 -> 128`, `100 -> 255`), or accepts raw `brightness_raw` (`0..=255`).
  - `cfg.face` — active face id (e.g. `slate`, `aurora`, `spark`, `focus`, `lake`)
  - `cfg.quiet` — `0` or `1` (dims display and pauses non-essential animations)
- **Built-in face metric map:**
  - `esp8266-oled` (`slate`): `host.name`, `sys.cpu`, `sys.mem`, `sys.disk`, `sys.gpu` (adaptive 3↔4 rows), `progress.*`, `cfg.*`
  - `esp32-tdisplay` (`aurora`, `spark`, `focus`): `host.name`, `sys.cpu`, `sys.mem`, `sys.disk`, `sys.gpu`, `progress.*`, `cfg.*`
  - `rp2040-matrix` (`lake`): `sys.cpu`, `sys.mem`, `sys.disk`, `cfg.*`
  - `suzu pulse` & `/app/`: all metrics, `host.name`, `cfg.*`, overlays, and 50-event log
- **Overlay timing:** Both the host default (`overlay_secs = 6` in `suzu.toml`) and `suzu_core` (`OVERLAY_MS = 6000`) use **6 seconds**. Changing `overlay_secs` in `suzu.toml` adjusts the host snapshot/SSE/`/app/`/`suzu pulse` overlay lifetime; serial firmwares expire overlays locally after `6 s`.
- **Disk monitoring (`sys.disk`):** Monitors the OS root/system mount (`/` on Unix, `C:\` on Windows) by default, configurable via `disk_mount = "/data"` in `suzu.toml` and reported explicitly in `GET /api/v1/info`.
- **In-place hot metric blinking (`sys.hot`):** When any host metric (`cpu`, `mem`, `disk`, `gpu`) crosses its `[alerts]` threshold (all default to `90%`, with `5%` hysteresis), the host immediately publishes `sys.hot` as a comma-separated token list (e.g. `cpu,disk`) and deletes it once cool — zero bytes on the wire during normal operation. Displays blink the offending number in-place (650 ms on / 250 ms off, suppressed in quiet mode) without covering other metrics, and color pane displays (`esp32-tdisplay`, `suzu pulse`, `/app/`) invert the hot pane to black background with orange border and foreground.

## 4. Device States (Pure RAM)

1. **Unnamed Idle:** Fresh power-on (no `host.name` in RAM). Ambient idle animation, no hostname. Emits `hi` every 2 s.
2. **Monitor (+ Overlay):** Entered on any valid host line (`snap`/`put`/`evt`). Draws hostname + live metrics; `evt` overlays for ~6 s (preempted only by `level >= active_level`).
3. **Named Idle:** Entered immediately on `bye` or after **30 s** of host silence while USB stays powered. Clears metrics and overlays, draws ambient idle with `host.name` preserved in RAM, emits `hi` every 2 s. Power loss or unplugging clears RAM completely.

## 5. Inbound Command Grammar (CLI / `/api/v1/cmd` / MCP)

| Line | Effect |
| --- | --- |
| `info\|ok\|warn\|error <key> [text…]` | Emit a timed overlay event and append to the 50-event ring. |
| `progress <id> [label…]` | Report a running activity (30 s TTL, refreshed on update; auto-expires if producer disappears). |
| `progress <id> <0..100>% [label…]` | Report a running activity with an explicit completion percentage. |
| `progress <id> wait [label…]` | Report an activity waiting for human input/approval (outranks routine `running` activities). |
| `progress <id> done\|fail [text…]` | Clear `<id>` atomically and emit a timed `ok` or `error` completion overlay. |
| `progress <id> clear` | Clear `<id>` quietly without an overlay. |
| `set <key> <value…>` | Set a board metric (prefix TTL defaults: `sys.` 10 s, `progress.` 30 s, `cfg.` permanent, others 1 h). |
| `del <key>` | Delete a board key (idempotent). |
| `quiet on\|off` | Set global `cfg.quiet` to `1` or `0`. |

**Work-in-progress rules:**
- Up to 32 concurrent activities are tracked in RAM (never persisted). When several compete for one display slot, `waiting` beats `running`, tie-broken by most recently updated.
- The winning activity is projected onto `progress.id`, `progress.state`, `progress.label`, optional `progress.pct`, and `progress.count` (when `> 1`) for serial displays, and exposed as `activity` in `GET /api/v1/state` and SSE `state` for `suzu pulse` and `/app/`.
- Urgent alert overlays (`warn` / `error`, or any active timed overlay) always stay visible above routine progress.
- `suzu run <key> -- <cmd…>` reports `progress <key> <cmd>`, refreshes every 10 s while running, and emits `done`/`fail` on exit. If `suzu serve` is unreachable, `suzu run` still executes `<cmd…>` transparently and returns its exact exit code.

## 6. Loopback HTTP API (`127.0.0.1:7899`)

Mutating `POST` endpoints reject cross-origin browser requests (`Origin` must be absent or loopback `http://127.0.0.1:*` / `http://localhost:*` / `http://[::1]:*`).

| Method & Path | Purpose |
| --- | --- |
| `GET /api/v1/info` | Service metadata: version, host, uptime, `disk_mount`, `overlay_secs`, config path, loaded boards & overlay status. |
| `GET /api/v1/state` | JSON snapshot: `host_name`, `quiet`, `metrics`, `overlay`, optional `activity`. |
| `GET /api/v1/log` | Recent 50-event ring buffer (JSON array). |
| `GET /api/v1/devices` | JSON inventory: live `devices` (with `update_available`) and serial `ports` (`live`, `candidate`, `busy`, `updating`, `ignored`). |
| `GET /api/v1/events[?client=pulse]` | Server-Sent Events stream emitting `state`, `log`, and `devices` JSON frames. |
| `POST /api/v1/cmd` | Execute one or more newline-delimited inbound commands (plain text body). |
| `POST /api/v1/devices/{id}/id` | Send `id` to a live device for 3 s visual identification (also aliased at `/identify`). |
| `POST /api/v1/devices/{id}/config` | Update per-device `brightness` (`0..=100` → `0..=255`), `brightness_raw` (`0..=255`), `rotation`, `face`, or `quiet`. Returns JSON `{ applied, saved, config_path?, error? }` (`500` if applied in RAM only because saving `suzu.toml` failed). |
| `POST /api/v1/devices/{target}/flash` | Silicon-verify and flash a serial port or live `chip-id` (optional JSON body `{"board":"..."}`). |
| `GET /app/*` | Optional zero-build static web app (disabled when started with `suzu serve --no-ui`). |
