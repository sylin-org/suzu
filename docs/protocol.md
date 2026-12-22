# Suzu Wire & HTTP Protocol (v1)

Writing a script? Start with the [command grammar](#5-producer-commands) and [HTTP API](#6-loopback-http-api). Building a display? The first four sections cover the USB serial link. See also [configuration](configuration.md) and [compatibility](compatibility.md).

Use 115200 baud, 8N1, and one UTF-8 line per message. End each line with `\n`. The shared firmware core ignores `\r`, unknown serial verbs, and malformed frames. Producer commands have separate error reporting.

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

During normal discovery the host waits for a valid `hi` before sending data. A bootloader probe or firmware write is a separate operation and can reset the device. On Unix, release RTS before DTR after opening the port to avoid holding some ESP boards in reset.

An upstream `cfg brightness` reports a raw value from 0 to 255. Report rotation in degrees (0, 90, 180, or 270) and use the face ID advertised in `hi`.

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
- Every outgoing snapshot and delta applies the same display-limit budget: `max_entries` (default `16`, matching `suzu_core`'s `SUZU_MAX_ENTRIES`), `max_key` (`32` bytes), `max_val` (`64` bytes), and `max_line` (e.g. `128` bytes, truncating values on a UTF-8 boundary). When oversubscribed, slots are reserved in priority order (`cfg.*` → `host.name` → `sys.cpu`/`sys.mem`/`sys.disk`/`sys.gpu`/`sys.hot` → `progress.*` & `badge.active` → optional keys) with alphabetical ordering within each tier. The host sends at most the configured number of entries. Oversized keys are omitted.
- Full snapshots (`snap` … `put` … `end`) are sent on connect and every **10 s** as keepalive and repair.
- Standard configuration keys (`cfg.*`, never expire):
  - `cfg.rotation` — `0`, `90`, `180`, or `270` (or `0`–`3`)
  - `cfg.brightness` — `0`–`255` (`0` turns OLED off; `cfg.quiet=1` caps brightness to ~20%). The HTTP `/config` endpoint converts UI percentages `0..=100` to `0..=255` via `round(pct * 255 / 100)` (`0 -> 0`, `50 -> 128`, `100 -> 255`), or accepts raw `brightness_raw` (`0..=255`).
  - `cfg.face` — active face id (e.g. `slate`, `aurora`, `spark`, `focus`, `lake`)
  - `cfg.quiet` — `0` or `1` (dims display and pauses non-essential animations)

### Display capabilities in 0.5.0

| Consumer | Visible data |
| --- | --- |
| Pulse | CPU, RAM, disk, optional GPU, activity, badges, overlay and recent events |
| Web dashboard | Host readings and custom metrics in the grid, activity, interactive badges, overlays and the event log. The face preview uses the four built-in readings, header progress, and badges. |
| ESP8266 Slate | Hostname, XOR ribbon progress, up to 3 visible 9×8 cap-height-aligned badges (smooth sliding carousel on overflow), up to four system rows, and event overlays |
| ESP32 Aurora, Spark and Focus | Smooth-scrolling hostname, 24 px header progress, 12×12 4-bit alpha badges (sliding carousel on overflow), four built-in readings, and event overlays |
| RP2040 Lake | Load-driven light patterns for CPU, RAM, disk and GPU when present, bottom-row progress bar, upper-corner color badges (rotating on overflow), and event ripples |

The ESP faces pick the first nonempty `progress.*` entry. They can show `progress.id` or `progress.count` instead of the label and percentage. For new faces, read `progress.label`, `progress.state` and `progress.pct` by name. Filtering by `want` controls delivery, while each face decides what to render.

### Timing and telemetry

- The host defaults to six-second overlays. `overlay_secs` changes the lifetime in the host snapshot, Pulse and browser. The serial `evt` frame carries no duration. Bundled firmware always uses six seconds from receipt.
- `sys.disk` is percentage used on the selected filesystem. The default is the system drive on Windows or `/` on Unix. A missing mount falls back to the largest available volume. See [disk selection](configuration.md#example).
- `sys.hot` lists hot readings as comma-separated tokens, for example `cpu,disk`. Each threshold defaults to 90% with five percentage points of hysteresis. The host removes the key when all readings cool. Supported faces blink the affected number in place. Quiet mode suppresses blinking. Threshold changes alone do not generate timed events.

## 4. Device States (Pure RAM)

1. **Unnamed Idle:** Fresh power-on (no `host.name` in RAM). Ambient idle animation, no hostname. Emits `hi` every 2 s.
2. **Monitor (+ Overlay):** Entered on any valid host line (`snap`/`put`/`evt`). Draws hostname + live metrics; `evt` overlays for ~6 s (preempted only by `level >= active_level`).
3. **Named Idle:** Entered immediately on `bye` or after **30 s** of host silence while USB stays powered. Clears metrics and overlays, draws ambient idle with `host.name` preserved in RAM, emits `hi` every 2 s. Power loss or unplugging clears RAM completely.

## 5. Producer commands

Prefix a command with `suzu` in a shell. Send the line alone to `suzu -`, `POST /api/v1/cmd`, or the `lines` argument of the stdio MCP tool `suzu_cmd`. Shell quotes group arguments. In a raw line, use plain text for the message. Quotes are literal.

Keys are 1–64 ASCII characters. Start with a lowercase letter or digit, then use lowercase letters, digits, `.`, `_`, or `-`. Activity IDs use the same form without a device scope. Labels, event messages, and metric values have a host limit of 256 UTF-8 bytes. The host accepts up to 512 stored metric keys.

| Line | Effect |
| --- | --- |
| `info\|ok\|warn\|error <key> [text…]` | Emit a timed overlay event and append to the 50-event ring. |
| `progress <id> [label…]` | Report a running activity (30 s TTL, refreshed on update; auto-expires if producer disappears). |
| `progress <id> <0..100>% [label…]` | Report a running activity with an explicit completion percentage. |
| `progress <id> wait [label…]` | Report an activity waiting for human input/approval (outranks routine `running` activities). |
| `progress <id> done\|fail [text…]` | Clear `<id>` atomically and emit a timed `ok` or `error` completion overlay. |
| `progress <id> clear` | Clear `<id>` quietly without an overlay. |
| `badge <name>` | Activate or silently renew a curated status badge (`lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`, plus friendly aliases). Default TTL is 600 s (`badge.` prefix); up to 8 active in stable order, projected to `badge.active` CSV. |
| `badge <name> off` | Explicitly remove a status badge. |
| `badge clear` | Remove all active status badges. |
| `set <key> <value…>` | Set a board metric (prefix TTL defaults: `sys.` 10 s, `progress.` 30 s, `badge.` 600 s, `cfg.` permanent, others 1 h). |
| `del <key>` | Delete a board key (idempotent). |
| `quiet on\|off` | Set global `cfg.quiet` to `1` or `0`. |

### Which activity appears?

- Up to 32 concurrent activities are tracked in RAM (never persisted). When several compete for one display slot, `waiting` beats `running`, tie-broken by most recently updated.
- The winning activity is projected onto `progress.id`, `progress.state`, `progress.label`, optional `progress.pct`, and `progress.count` (when `> 1`) for serial displays, and exposed as `activity` in `GET /api/v1/state` and SSE `state` for `suzu pulse` and `/app/`.
- Events go into the log even when they cannot interrupt the active overlay. Equal or higher severity wins, in the order `info`, `ok`, `warn`, `error`. An overlay takes precedence over routine activity.
- `suzu run <key> -- <command…>` is a CLI wrapper. It reports an activity, refreshes every 10 seconds, and reports completion or failure when the child exits. See [exit behavior](compatibility.md#command-exit-status).

### Status badges

- Canonical vocabulary (8 badges): `lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`.
- Accepted aliases: `padlock` (`lock`), `exclamation`/`warn`/`warning` (`alert`), `reload`/`refresh` (`sync`), `watch` (`eye`), `zap`/`lightning` (`bolt`), `health` (`heart`), `tool`/`tools` (`wrench`).
- Active badges live in RAM only, expire after 600 seconds by default (`ttl_secs["badge."]`), and preserve insertion order. Renewing an active badge extends its TTL silently without emitting an event or reordering icons.
- Over serial, active badges are projected onto a single tier-3 key (`put badge.active lock,heart,bell` or `del badge.active` when none remain), consuming at most one entry in the firmware's 16-entry table. `badge.active` is reserved for this internal projection (manual `set` and `del` on `badge.active` are rejected). Over HTTP/SSE, `GET /api/v1/state` also exposes structured `badges` (`name`, `updated_unix_ms`, `remaining_ms`).
- Command grammar works identically across CLI (`suzu badge …`), stdin (`suzu -`), HTTP (`POST /api/v1/cmd`), and MCP (`suzu_cmd`): `badge <name>`, `badge <name> off`, or `badge clear`. Running `suzu badge` with no arguments in the CLI prints currently active badges and their remaining lifetimes.

### MCP

Start `suzu mcp` from a client that supports stdio. It forwards producer commands to a running service. Pass this object as the arguments to `suzu_cmd`.

```json
{"lines":"progress build 58% Running tests\nset build.tests 38"}
```

The tool accepts producer commands such as `quiet`, `set`, and `del`. `run` is available only through the CLI. Use the originating application to approve, cancel, or resume work. See the [client configuration](../examples/mcp-client.json).

## 6. Loopback HTTP API

The default base URL is `http://127.0.0.1:7899`. POST requests may omit `Origin`. When present, it must be an HTTP origin with the exact host `127.0.0.1`, `localhost`, or `[::1]` and an optional valid port. Other origins receive `403`.

```sh
curl -fsS -H 'Content-Type: text/plain' --data-binary 'progress build 58% Running tests' http://127.0.0.1:7899/api/v1/cmd
curl -fsS http://127.0.0.1:7899/api/v1/state
```

A batch returns one `ok` or `err <reason>` line per nonblank command. The server processes the entire batch in order. If any line fails, the response is `400` and successful lines still take effect. An all-successful batch returns `200`.

| Method & Path | Purpose |
| --- | --- |
| `GET /api/v1/info` | Service version, host, `started_at_unix_ms`, `disk_mount`, `overlay_secs`, config path, loaded boards & overlay status. |
| `GET /api/v1/state` | JSON snapshot: `host_name`, `quiet`, `metrics`, `overlay`, optional `activity`, and active `badges` (`name`, `updated_unix_ms`, `remaining_ms`). |
| `GET /api/v1/log` | Recent 50-event ring buffer (JSON array). |
| `GET /api/v1/devices` | JSON inventory: live `devices` (with `update_available`) and serial `ports` (`live`, `candidate`, `busy`, `updating`, `ignored`). |
| `GET /api/v1/events[?client=pulse]` | Server-Sent Events stream emitting `state`, `log`, and `devices` JSON frames. |
| `POST /api/v1/cmd` | Execute one or more newline-delimited inbound commands (plain text body). |
| `POST /api/v1/devices/{id}/id` | Send `id` to a live device for 3 s visual identification (also aliased at `/identify`). |
| `POST /api/v1/devices/{id}/config` | Update per-device `brightness` (`0..=100` → `0..=255`), `brightness_raw` (`0..=255`), `rotation`, `face`, or `quiet`. Returns JSON `{ applied, saved, config_path?, error? }` (`500` on save failure after application). |
| `POST /api/v1/devices/{target}/flash` | Silicon-verify and flash a serial port or live `chip-id` (optional JSON body `{"board":"..."}`). |
| `GET /app/*` | Optional zero-build static web app (disabled when started with `suzu serve --no-ui`). |

### Event stream

Subscribe to `GET /api/v1/events` using a Server-Sent Events client. Each connection starts with `state`, `log`, and `devices`. Parse each event's data as JSON. Replace the matching view when a new event arrives. The log is a complete recent history, so appending every response would duplicate entries. A graceful shutdown can send `bye`.

### Device settings

POST a JSON object with `Content-Type: application/json` to `/api/v1/devices/{id}/config`. Use the live chip ID from `GET /api/v1/devices`. Omitted settings stay unchanged.

```json
{"brightness":50,"rotation":90,"quiet":false}
```

Use either `brightness` or `brightness_raw` in a single request. Read `applied` and `saved` separately. An instance without a configuration path can return `200` with `saved: false`. A failed disk write returns `500` with `applied: true` and `saved: false`. Check the service user's write access before retrying.

[Back to Suzu](../README.md) · [Example producers](../examples/README.md) · [Board guide](bring-your-own-device.md)
