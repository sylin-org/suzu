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
- Every outgoing line is guaranteed to fit within the device's `max` byte budget (including `\n`), truncating values on a UTF-8 character boundary (or skipping the key if even an empty value does not fit).
- Full snapshots (`snap` … `put` … `end`) are sent on connect and every **10 s** as keepalive and repair.
- Standard configuration keys (`cfg.*`, never expire):
  - `cfg.rotation` — `0`, `90`, `180`, or `270` (or `0`–`3`)
  - `cfg.brightness` — `0`–`255` (`0` turns OLED off; `cfg.quiet=1` caps brightness to ~20%)
  - `cfg.face` — active face id (e.g. `slate`, `aurora`, `spark`, `focus`, `lake`)
  - `cfg.quiet` — `0` or `1` (dims display and pauses non-essential animations)

## 4. Device States (Pure RAM)

1. **Unnamed Idle:** Fresh power-on (no `host.name` in RAM). Ambient idle animation, no hostname. Emits `hi` every 2 s.
2. **Monitor (+ Overlay):** Entered on any valid host line (`snap`/`put`/`evt`). Draws hostname + live metrics; `evt` overlays for ~6 s (preempted only by `level >= active_level`).
3. **Named Idle:** Entered immediately on `bye` or after **30 s** of host silence while USB stays powered. Clears metrics and overlays, draws ambient idle with `host.name` preserved in RAM, emits `hi` every 2 s. Power loss or unplugging clears RAM completely.

## 5. Inbound Command Grammar (CLI / `/api/v1/cmd` / MCP)

| Line | Effect |
| --- | --- |
| `info\|ok\|warn\|error <key> [text…]` | Emit a timed overlay event and append to the 50-event ring. |
| `set <key> <value…>` | Set a board metric (prefix TTL defaults: `sys.` 10 s, `cfg.` permanent, others 1 h). |
| `del <key>` | Delete a board key (idempotent). |
| `quiet on\|off` | Set global `cfg.quiet` to `1` or `0`. |

## 6. Loopback HTTP API (`127.0.0.1:7899`)

Mutating `POST` endpoints reject cross-origin browser requests (`Origin` must be absent or loopback `http://127.0.0.1:*` / `http://localhost:*` / `http://[::1]:*`).

| Method & Path | Purpose |
| --- | --- |
| `GET /api/v1/info` | Service metadata: version, host, uptime, config path, loaded boards & overlay status. |
| `GET /api/v1/state` | JSON snapshot: `host_name`, `quiet`, `metrics`, `overlay`. |
| `GET /api/v1/log` | Recent 50-event ring buffer (JSON array). |
| `GET /api/v1/devices` | JSON inventory: live `devices` (with `update_available`) and serial `ports` (`live`, `candidate`, `busy`, `updating`, `ignored`). |
| `GET /api/v1/events[?client=pulse]` | Server-Sent Events stream emitting `state`, `log`, and `devices` JSON frames. |
| `POST /api/v1/cmd` | Execute one or more newline-delimited inbound commands (plain text body). |
| `POST /api/v1/devices/{id}/id` | Send `id` to a live device for 3 s visual identification. |
| `POST /api/v1/devices/{id}/config` | Update per-device `brightness`, `rotation`, `face`, or `quiet` live and persist to `suzu.toml`. |
| `POST /api/v1/devices/{target}/flash` | Silicon-verify and flash a serial port or live `chip-id` (optional JSON body `{"board":"..."}`). |
| `GET /app/*` | Optional zero-build static web app (disabled when started with `suzu serve --no-ui`). |
