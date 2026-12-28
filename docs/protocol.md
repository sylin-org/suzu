# Suzu wire and HTTP protocol (v1)

If you are writing a script or MCP client, start with the [producer commands](#5-producer-commands) and [HTTP API](#6-loopback-http-api). If you are building a USB display, sections 1 through 4 cover the serial link. See also [configuration](configuration.md), [compatibility](compatibility.md), and [hardware](hardware.md).

Serial connections use 115200 baud, 8N1, and one UTF-8 line per message ending in `\n`. The shared firmware core ignores `\r`, unknown serial verbs, and malformed frames. Producer commands have their own error reporting.

## 1. Device to host (serial)

```text
hi <chip-id> <board> <fw-ver> [hz=<n>] [max=<bytes>] [want=<p1,p2,...>] [faces=<f1,f2,...>] [counted=1] [evtms=1] [entries=<n>] [key=<bytes>] [val=<bytes>]
cfg <rotation|face|brightness> <value>
log <text…>
```

- Send a complete ASCII `hi` line. The firmware version accepts 1–32 characters from `[A-Za-z0-9._+-]`. The 0.6 candidate discards corrupted greetings and lines longer than 4096 bytes including the newline, then waits for the next greeting.
- `hi` is sent immediately on entering Idle (unnamed or named) and every 2 s while idle. If a live device sends a valid `hi` while already in Monitor, the host detaches the session and re-handshakes cleanly.
- `cfg` is sent optionally by a live device when the user changes a preference on hardware (such as physical buttons sending `cfg rotation 90` or `cfg face spark`). The host accepts exactly three upstream fields: `rotation` (`0`, `90`, `180`, or `270`), `face` (`1` to `32` chars of `[A-Za-z0-9._-]`), and `brightness` (`0` to `255`). Upstream `cfg quiet` is not accepted. Valid updates apply as `@<chip-id>/cfg.<field>` and save atomically to `suzu.toml` so devices stay RAM-only.
- `log <text…>` is reserved for device diagnostics and is currently ignored silently by the host.
- `chip-id` comes from silicon (for example `esp8266-a1b2c3`, `esp32-d4e5f6`, `rp2040-1234abcd`).
- `board` matches a `devices/*/board.toml` entry (`esp8266-oled`, `esp32-tdisplay`, `rp2040-matrix`) or `custom`.
- Optional `key=value` fields override manifest defaults (`hz` clamped to `1..=60`, `max` clamped to `32..=1024`, `want`, `faces`). Unknown named fields are ignored. Every field after the firmware version must have a nonempty name followed by `=`. A bare word can indicate two greetings joined during a USB reset. The host discards the entire line without attaching or resetting a live session. When `board` is `custom` (or not in the manifest), defaults are `hz=2`, `max=128`, `want=host.,sys.,cfg.`, `faces=default`, `max_entries=16`, `max_key=32`, and `max_val=64` (`max_entries`, `max_key`, and `max_val` come from the manifest or defaults unless the greeting advertises `entries` (1–64), `key` (8–64) or `val` (16–256)).

During passive discovery, the host opens non-ignored ports matching a known board VID:PID with DTR and RTS low and sends zero bytes until it receives a valid `hi`. Bootloader probing and firmware writes are separate actions that can reset the device. On Unix, release RTS before DTR after opening the port so ESP auto-reset circuits are not held in reset.

## 2. Host to device (serial)

| Line | Meaning |
| --- | --- |
| `snap <count>` | With `counted=1`, stage exactly this many distinct `row` frames. A missing, duplicate, malformed or late row discards the repair. |
| `row <key> <value…>` | Counted snapshot entry. Only valid inside a counted repair. A lost start cannot convert these rows into deltas. |
| `evtms <ms> <level> <key> [text…]` | With `evtms=1`, use the remaining lifetime in milliseconds (1–60000). |
| `snap` | Begin atomic full-state snapshot (clears staging buffer; a second `snap` restarts staging; abandoned after 1 s, on `del`/`evt`/`bye`, or on 30 s silence; `id` and `boot` do not abandon staging). |
| `put <key> <value…>` | Set a key (into staging during `snap`, or directly onto the live board otherwise). |
| `end` | Commit the staging buffer atomically as the live board (keepalive, repairs dropped `del` lines, prevents mid-sync tearing). |
| `del <key>` | Remove a key from the live board. |
| `evt <level> <key> [text…]` | Show a timed event overlay (`level` in `info`, `ok`, `warn`, `error`) for 6 s, then return to monitor mode. |
| `id` | Identify this physical unit for 3 s (visual blink or banner; outranks overlays). |
| `bye` | Graceful host shutdown: clear metrics and overlays immediately and enter Named Idle (keeping `host.name` and display preferences in RAM). |
| `boot` | *(Optional, RP2040)* Reboot into the USB bootloader (`RPI-RP2`) for hands-free UF2 updates. |

### Wire value formats

| Key | Format | Example |
| --- | --- | --- |
| `host.name` | Display hostname string | `archive` |
| `sys.cpu`, `sys.mem`, `sys.disk`, `sys.gpu` | Bare integer `0` to `100` (no `%` suffix) | `42` |
| `sys.hot` | Lowercase CSV in fixed order `cpu,mem,disk,gpu` (deleted when empty) | `cpu,disk` |
| `progress.id` | Winning activity ID | `backup` |
| `progress.state` | `running` or `waiting` | `running` |
| `progress.label` | Single-line label (falls back to `progress.id`) | `Copying photos` |
| `progress.pct` | Bare integer `0` to `100` (omitted when absent) | `42` |
| `progress.count` | Live activity count (sent only when `> 1`) | `2` |
| `badge.active` | Canonical lowercase badge CSV in insertion order (deleted when empty) | `lock,sync` |
| `cfg.rotation` | `0`, `90`, `180`, or `270` (`suzu_core` also accepts `0` to `3`) | `90` |
| `cfg.brightness` | `0` to `255` (`0` turns display/backlight/LEDs off) | `128` |
| `cfg.face` | Face ID string | `aurora` |
| `cfg.quiet` | `0` or `1` | `0` |

### Example serial transcript

This example uses the T-Display with legacy framing.

```text
# Device -> Host (idle beacon)
hi esp32-d4e5f6 esp32-tdisplay 0.1.11 hz=10 max=256 want=host.,sys.,progress.,badge.,cfg. faces=aurora,spark,focus

# Host -> Device (initial full snapshot)
snap
put cfg.brightness 191
put cfg.face aurora
put host.name archive
put sys.cpu 34
put sys.mem 61
put sys.disk 48
put badge.active lock
end

# Host -> Device (rate-quantized deltas, task, alert, identify, shutdown)
put sys.cpu 92
put sys.hot cpu
put progress.id backup
put progress.state running
put progress.label Copying photos
put progress.pct 42
evt ok backup Archive verified
id
bye
```

## 3. Fitting, scoping, and config keys

- The composer strips `@<chip-id>/` prefixes when delivering to the matching device, with scoped keys overriding unscoped keys of the same name and foreign scopes hidden.
- Every outgoing snapshot and delta follows the same display budget: `max_entries` (default `16`, matching `suzu_core`'s `SUZU_MAX_ENTRIES`), `max_key` (`32` bytes), `max_val` (`64` bytes), and `max_line` (for example `128` bytes on ESP8266/RP2040 or `256` on ESP32, truncating values on a UTF-8 boundary). When oversubscribed, slots are reserved in priority order: recognized display preferences, then `host.name`, then `sys.cpu`/`sys.mem`/`sys.disk`/`sys.gpu`/`sys.hot`, then `progress.*` and `badge.active`, and finally optional keys, sorted alphabetically within each tier. Oversized metric keys are omitted. An oversized event key uses the fallback `event` with the original ID appended to the message where space permits. Severity is preserved. The log retains the original key and text.
- Full snapshots (`snap` … `put` … `end`, or negotiated `snap N` … `row` … `end`) are sent on connect and every 10 s as keepalive and repair.
- Standard configuration keys (`cfg.*`, always permanent):
  - `cfg.rotation`: `0`, `90`, `180`, or `270` (or `0` to `3` in `suzu_core`)
  - `cfg.brightness`: `0` to `255` (`0` turns off the OLED panel, TFT backlight, or matrix LEDs; `cfg.quiet=1` caps brightness to 20% on ESP boards and 15% on RP2040 Matrix). The HTTP `/config` endpoint converts UI percentages `0..=100` to `0..=255` via `round(pct * 255 / 100)` (`0 -> 0`, `50 -> 128`, `100 -> 255`), or accepts `brightness_raw` (`0..=255`).
  - `cfg.face`: active face ID (`slate`, `aurora`, `spark`, `focus`, `lake`)
  - `cfg.quiet`: `0` or `1` (dims the display and pauses non-essential animations)

### Display capabilities

See [release and development builds](compatibility.md#release-and-development-builds) for the firmware bundled with each host.

| Consumer | Visible data |
| --- | --- |
| Pulse | CPU, RAM, disk, optional GPU, active overlay and activity simultaneously, badges, and recent events |
| Web dashboard | Host readings and custom metrics in the grid, activity, interactive badges, overlays, event log, and live previews of Slate, Aurora, Spark, and Focus |
| ESP8266 Slate | Hostname, progress bar (`progress.label`, `progress.state`, `progress.pct`), up to 3 visible 9×8 badges (sliding on overflow), 3 or 4 system rows, and event overlays |
| ESP32 Aurora, Spark, Focus | Smooth-scrolling hostname, 24 px header progress, 12×12 tinted badges (sliding on overflow), 4 system readings, and event overlays |
| RP2040 Lake | Load-driven light patterns for CPU, RAM, disk, and GPU, bottom-row progress bar, upper-corner badges (rotating on overflow), and event ripples |

All three boards use `suzu::read_progress(core)`. The ESP faces can show the activity label and percentage. Lake uses the bottom LED row to indicate progress or a waiting state. The `want` prefixes control which keys reach the board.

### Timing and telemetry

- Host overlays default to 6 seconds (`overlay_secs` changes the duration in the host snapshot, Pulse, and `/app/`). The host supplies the remaining duration to `evtms=1` peers. Legacy `evt` frames run for six seconds from receipt.
- `sys.disk` reports the percentage of space used on the selected filesystem. See [disk selection](configuration.md#disk-selection) for platform defaults and fallback behavior.
- `sys.hot` lists hot readings as comma-separated tokens such as `cpu,disk`. Thresholds default to 90% with 5 percentage points of hysteresis, and the host removes `sys.hot` once all readings cool. Supported faces blink the affected number in place unless quiet mode is on. Threshold changes alone do not emit timed events.

## 4. Device states (RAM only)

1. Unnamed Idle: fresh power-on with no `host.name` in RAM. Shows an ambient idle animation with no hostname and emits `hi` immediately, then every 2 s.
2. Monitor (with overlay): entered on any valid `snap`, `put`, `end`, `del`, `evt`, or `id` line (`bye` and `boot` do not enter Monitor). Draws the hostname and live metrics; `evt` overlays run for 6 s and are preempted only when `level >= active_level`.
3. Named Idle: entered immediately on `bye` or after 30 s of host silence while USB stays powered. Clears metrics and overlays, draws ambient idle with `host.name`, brightness, rotation, face and quiet mode kept in RAM, and emits `hi` immediately, then every 2 s. Power loss or unplugging clears RAM completely.

## 5. Producer commands

Prefix a command with `suzu` in a shell, or send bare lines to `suzu -`, `POST /api/v1/cmd`, or the `lines` argument of the stdio MCP tool `suzu_cmd`. In a shell, quotes group arguments (which the CLI joins with spaces); in a raw line, write plain text because quotes are kept literally.

| Line | Effect |
| --- | --- |
| `info\|ok\|warn\|error <key> [text…]` | Emit a timed overlay event and append it to the 50-event ring (`[text…]` may be omitted). |
| `progress <id> [label…]` | Report a running activity (30 s TTL, refreshed on update). |
| `renew <id>` (0.6) | Extend the lifetime of a live activity by resetting its expiry to the configured lifetime from now. Preserve the state, label, percentage, last update time and display priority. A missing, expired or cleared ID returns HTTP 400. |
| `progress <id> <0..100>% [label…]` | Report a running activity with an explicit completion percentage. |
| `progress <id> wait\|waiting [label…]` | Report an activity waiting for input or approval (outranks `running`). |
| `progress <id> done\|ok\|fail\|error [text…]` | Clear `<id>` and emit a timed `ok` or `error` overlay (still emits the overlay if `<id>` expired or never existed). |
| `progress <id> clear\|cancel` | Clear `<id>` without an overlay (idempotent). |
| `badge <name>` | Activate or renew a status badge (`lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`, plus aliases) with no event/overlay. Default TTL 600 s; up to 8 active in insertion order. |
| `badge <name> off` | Remove one status badge (idempotent; raw lines also accept `clear` or `del`). |
| `badge clear` | Remove all active status badges (idempotent). |
| `set <key> <value…>` | Set a board metric. Empty values and embedded NUL are rejected. Use `del` to remove an entry. (Prefix TTL defaults: `sys.` 10 s, `progress.` 30 s, `badge.` 600 s, `cfg.` and `host.name` permanent, others 1 h). |
| `del <key>` | Delete a board key (idempotent). |
| `quiet on\|off` | Set global `cfg.quiet` to `1` or `0` (RAM-only). |

### Keys, limits, and parsing edge cases

- Key format: `1` to `64` ASCII bytes, starting with `[a-z0-9]`, followed by `[a-z0-9._-]`. Uppercase letters are rejected (not lowercased). Optional device scope syntax `@<scope>/<bare>` allows `1` to `64` bytes of `[A-Za-z0-9._-]` for `<scope>`.
- Scoping per verb: `set` and `del` support `@<chip-id>/` device scopes. `progress` rejects device-scoped IDs when starting or updating an activity. Event verbs (`info`/`ok`/`warn`/`error`) treat any `@scope/` text literally as a global overlay key.
- Use `badge` commands to manage badges. Development builds reject `set` and `del` for `badge.active`, including device-scoped forms.
- Limits and overflow: values, labels, and event text have a 256 UTF-8 byte limit on the host; keys have a 64-byte limit; up to 32 concurrent activities and 512 stored metric keys are allowed. Exceeding any limit returns an error (`err ...` / HTTP `400`) rather than silently truncating or evicting (per-device truncation happens later in the serial composer).
- Newlines and carriage returns: batch execution splits on `\n` and `\r\n`, so sanitize multi-line strings before passing them as CLI arguments or HTTP lines (otherwise embedded newlines split into extra commands). Bare `\r` inside a value is replaced with a space.
- `progress` keyword parsing: the parser checks the first whitespace-separated token after `<id>` case-sensitively for `wait`, `waiting`, `done`, `ok`, `fail`, `error`, `clear`, `cancel`, or `<token>%` (an invalid percentage like `150%` or `abc%` returns an error). Avoid dynamic labels whose first word is one of those tokens.
- Partial `progress` updates: each `progress <id> ...` call replaces the activity entry completely. Omitting the label resets it to `<id>`, and omitting the percentage clears the previous percentage.

### Activity, overlay, and badge rules

- Up to 32 concurrent activities stay in RAM. When several compete for one display slot, `waiting` beats `running`, with ties broken by the most recent update (then lexicographically greatest ID).
- During a structured activity, the five standard progress fields below take precedence over raw `set progress.*` values, including scoped values. Any unexpired raw fields reappear when all activities end.
- The winning activity projects onto `progress.id`, `progress.state`, `progress.label`, optional `progress.pct`, and `progress.count` (when `> 1`) for serial displays, and appears as `activity` in `GET /api/v1/state` and SSE `state`.
- Overlay preemption: equal or higher severity wins (`info < ok < warn < error`), and lower-severity events still go into `/api/v1/log`. On hardware displays and `/app/`, any active timed overlay takes full precedence over both `waiting` and `running` activities (and hides badges) until it expires, after which an unexpired activity reappears. `suzu pulse` renders both overlay and activity simultaneously.
- Badges: canonical names are `lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`. Aliases (`padlock`, `exclamation`/`warn`/`warning`, `reload`/`refresh`, `watch`, `zap`/`lightning`, `health`, `tool`/`tools`) normalize to canonical lowercase names everywhere. Neither initial activation nor renewal emits an overlay or log entry. Over serial, active badges project onto one tier-3 key (`badge.active`).

### CLI and `suzu run` behavior

Each `suzu run <id>` invocation reports to `POST /api/v1/run` with its own owner ID. A `progress <id>` hook that supplies a label, percentage, or waiting state creates or updates a separate activity. `renew <id>` extends only that hook activity. Using `clear`, `cancel`, `done`, `ok`, `fail`, or `error` after `progress <id>` clears all active reports with that ID, including wrapped runs. The child processes keep running. The daemon remembers cleared owners for 30 seconds. Once a wrapper receives HTTP 409, it stops reporting, including on exit. Restarting the daemon clears this in-memory history.

- Addressing: client commands default to `127.0.0.1:7899`. Pass `--host <addr>` (accepts `host:port` or `http://host:port`; place it before trailing args or `--`). `suzu` does not read `SUZU_URL`, `SUZU_HOST`, or `RUST_LOG`.
- Offline and error exit codes: standard CLI verbs (`progress`, `ok`, `badge`, `set`, `state`, `log`, `list`, `-`) use a 5 s timeout, print errors to stderr, and exit `1` when `suzu serve` is unreachable or returns HTTP `>= 400`. In `set -e` scripts where status reporting is optional, append `|| true`.
- `suzu -` (stdin batch): buffers all of stdin until EOF and sends one `POST /api/v1/cmd` request (it does not stream line-by-line). On partial failure (HTTP `400`), valid lines still take effect on the server, while `suzu -` writes the server reply to stderr and exits `1`.
- Inspection commands print human-readable text by default. The current checkout adds JSON output for the commands below. `suzu badge` still prints text.
- `suzu run <key> -- <command…>` passes stdin, stdout, and stderr through to the child. Each report has a 300 ms timeout. Heartbeats repeat at one third of the activity lifetime, between 250 ms and 10 s. Each carries the label (up to 48 UTF-8 bytes of the command line), so the next heartbeat restores an expired report or one lost during a daemon restart. Refreshing a live report preserves its display priority. If the daemon is unavailable, the wrapper retries after 2 s. An invalid key disables reporting. Neither condition interrupts the child or prints a reporting error.
- On exit, the wrapper reports `done ({secs}s)` for exit code 0 or `fail exit <code> ({secs}s)` for a nonzero code. A launch failure sends `clear`. These reports affect only the invocation's owner ID. The wrapper installs no custom `SIGINT` or `SIGTERM` handlers. If the wrapper is killed, its activity expires after its TTL. On Unix, a child terminated by a signal yields `128 + signal number`. See [exit code mapping](compatibility.md#command-exit-status).

### JSON output and health probes

| Command | JSON on stdout |
| --- | --- |
| `suzu state --json` | Current host, metrics, quiet mode and any active display state from `/api/v1/state` |
| `suzu log --json` | Array of recent events, oldest first |
| `suzu list --json` | Object containing `devices` and `ports` |
| `suzu boards --json` | Offline inventory of `boards` and `overlay_dirs`. Each board includes its source and each directory includes its path and existence flag. An explicit `--devices-dir` is included. |
| `suzu doctor --json` | Boolean `healthy`, a `summary` of `ok`, `warn` and `fail` counts, and a `checks` array with level, area, message and optional hint |
| `suzu health --json` | Boolean `healthy`, target `host` and `client_version`. Success adds `service_version`, `version_match`, `host_name`, `serial_enabled` and `auto_update`. Failure adds `error`. |

`state`, `log` and `list` validate the response before printing it. Malformed responses fail with exit code 1.

For a lightweight probe, `suzu health` reads `GET /api/v1/info` with a two-second socket timeout. A usable reply exits 0 even when versions differ. Older services can omit the serial or update flags, which appear as `null` in JSON. A connection error, HTTP error or invalid reply exits 1. Text failures go to stderr. With `--json` the error appears once on stdout.

Use `suzu doctor --check --json` for a wider check. The `healthy` field requires a successful service check against `/api/v1/state` and zero failed checks. With `--check` that same condition determines exit 0, otherwise the command exits 1. Without `--check` only a failure changes the exit code to 1, so a service warning alone can produce `healthy: false` and exit 0.

### MCP (`suzu mcp`)

`suzu mcp` speaks newline-delimited JSON-RPC 2.0 over stdio and forwards commands to a running service. It connects lazily on each tool call (so it can start before `suzu serve` is up) and accepts `--host <addr>`. Client config (also in [examples/mcp-client.json](../examples/mcp-client.json)):

```json
{
  "mcpServers": {
    "suzu": {
      "command": "suzu",
      "args": ["mcp"],
      "env": {}
    }
  }
}
```

The 0.6 bridge advertises two tools. `suzu_state` takes an empty object and returns the current `GET /api/v1/state` JSON as text without changing the display. `suzu_cmd` takes a nonempty `lines` string and accepts the same commands as stdin, including `renew <id>`.

The bridge answers `ping` with an empty result, ignores notifications, and reports malformed JSON with code `-32700` and a null ID. Unknown methods return `-32601`. An unknown tool or invalid tool arguments return `-32602`. The next input line starts a new request.

Example arguments for `suzu_cmd`

```json
{"lines":"progress build 58% Running tests\nset build.tests 38"}
```

On HTTP `200`, `suzu_cmd` returns `isError: false` with the plain-text reply. On HTTP `400` (partial batch error, valid lines still applied) or an unreachable daemon, it returns `isError: true` with the error text. `run` is CLI-only; approvals and cancellations stay in the originating tool.

Because `progress` activities expire after 30 s unless refreshed, a blocked LLM waiting for human approval cannot keep heartbeating via MCP alone. Pair `progress <id> wait` with a lasting badge (`badge bell` or `badge alert`, 10-minute default TTL) and a `warn` event, refresh from a host-side hook, or raise `"progress."` under `[ttl_secs]` in [suzu.toml](configuration.md).

## 6. Loopback HTTP API

The default base URL is `http://127.0.0.1:7899`. All seven `POST` routes check `Origin` when present: it must be `http://127.0.0.1`, `http://localhost`, or `http://[::1]` with an optional valid port (`1..=65535`), or the server returns `403`. Requests without an `Origin` header are allowed.

| Method & Path | Purpose |
| --- | --- |
| `GET /api/v1/info` | Service version, host, `started_at_unix_ms`, `disk_mount`, `overlay_secs`, config path, alert thresholds, loaded boards, and overlay dirs. |
| `GET /api/v1/state` | Current snapshot (`host_name`, `quiet`, `metrics`, `overlay`, optional `activity`, optional `badges`). |
| `GET /api/v1/log` | Up to 50 recent events, ordered oldest-first (`seq` ascending). |
| `GET /api/v1/devices` | Live `devices` (with capabilities and `update_available`), serial `ports`, opaque per-port `targets` tokens, and the last 32 `updates` in RAM. |
| `GET /api/v1/events[?client=pulse]` | Server-Sent Events stream (`state`, `log`, `devices`, and `bye` on shutdown). |
| `POST /api/v1/run` | Wrapper JSON with `id`, per-process `owner`, `action` (running, done, fail, clear) and `text`. Returns the heartbeat interval in ms. HTTP 409 stops a cleared owner. |
| `GET /api/v1/devices/{target}/flash` | Preview a flash plan without touching the device. The plan contains the target `token` and an `images` map keyed by eligible board ID. Each entry contains the full image `sha256` and the board specification digest `pack`. |
| `POST /api/v1/devices/{target}/flash/verified` | Send the approved preview in `plan` and optionally select a `board`. Setup and the dashboard use this route. A target change or digest mismatch aborts before reboot or erase. On shared USB bridges, ROM detection must select one of the approved images. |
| `POST /api/v1/cmd` | Execute one or more newline-delimited producer commands (UTF-8 body, 2 MiB max). |
| `POST /api/v1/devices/{id}/id` | Send `id` to a live device for 3 s visual identification. |
| `POST /api/v1/devices/{id}/identify` | Alias for `POST /api/v1/devices/{id}/id`. |
| `POST /api/v1/devices/{id}/config` | Update per-device `brightness` (`0..=100`), `brightness_raw` (`0..=255`), `rotation`, `face`, or `quiet`. |
| `POST /api/v1/devices/{target}/flash` | Silicon-verify and flash a serial port or live `chip-id` (optional JSON `{"board":"..."}`). |
| `GET /app/*` | Optional zero-build static web app (disabled by `suzu serve --no-ui`). |

### Executing commands (`POST /api/v1/cmd`)

`Content-Type` is not enforced (valid UTF-8 is required; bodies over 2 MiB return `413`). Both `\n` and `\r\n` line endings work, blank lines are skipped, and `#` comments are not supported (`#` fails as an unknown verb). Every non-blank line runs in order with no rollback; responses are `text/plain; charset=utf-8` with one `ok` or `err <reason>` line per command (`200` if all pass or body is empty, `400` if any line fails).

Multi-line `curl`:

```sh
curl -fsS --data-binary $'badge sync\nprogress build 58% Running tests' http://127.0.0.1:7899/api/v1/cmd
# Response (200 OK):
# ok
# ok
```

PowerShell:

```powershell
Invoke-RestMethod -Method Post -Uri http://127.0.0.1:7899/api/v1/cmd `
  -ContentType 'text/plain; charset=utf-8' `
  -Body "badge sync`nprogress build 58% Running tests"
```

### Example JSON responses

`GET /api/v1/state` (`overlay` is `null` when inactive; `activity`, `activity.pct`, and `badges` are omitted when absent):

```json
{
  "host_name": "archive",
  "quiet": false,
  "metrics": {
    "badge.active": "lock",
    "host.name": "archive",
    "progress.id": "backup",
    "progress.label": "Copying photos",
    "progress.pct": "42",
    "progress.state": "running",
    "sys.cpu": "24",
    "sys.disk": "61",
    "sys.mem": "48"
  },
  "overlay": null,
  "activity": {
    "id": "backup",
    "state": "running",
    "label": "Copying photos",
    "pct": 42,
    "updated_unix_ms": 1760000000000,
    "remaining_ms": 28400,
    "active_count": 1
  },
  "badges": [
    {
      "name": "lock",
      "updated_unix_ms": 1760000000000,
      "remaining_ms": 594000
    }
  ]
}
```

`GET /api/v1/log` (oldest-first array):

```json
[
  {
    "seq": 12,
    "level": "ok",
    "key": "backup",
    "text": "Archive verified",
    "at_unix_ms": 1760000010000
  }
]
```

The following `GET /api/v1/devices` example uses the development firmware. Use `devices[].id` as `{id}` in `/api/v1/devices/{id}/config` and `/api/v1/devices/{id}/id`.

```json
{
  "devices": [
    {
      "id": "esp32-d4e5f6",
      "board": "esp32-tdisplay",
      "fw_version": "0.1.11",
      "kind": "serial",
      "endpoint": "COM5",
      "capabilities": {
        "want": ["host.", "sys.", "progress.", "badge.", "cfg."],
        "hz": 10,
        "max_line": 256,
        "max_entries": 16,
        "max_key": 32,
        "max_val": 64,
        "faces": ["aurora", "spark", "focus"]
      },
      "update_available": null
    }
  ],
  "ports": [
    {
      "port": "COM5",
      "vid_pid": "1a86:55d4",
      "status": "live",
      "matching_boards": ["esp32-tdisplay"],
      "detail": "esp32-d4e5f6 (esp32-tdisplay)"
    }
  ]
}
```

`GET /api/v1/info` returns `version`, `host_name`, `listen`, `started_at_unix_ms`, `sample_ms`, `overlay_secs`, `disk_mount`, `auto_update`, `config_path`, `config_exists`, `alerts`, `boards`, and `overlay_dirs`.

In 0.6, `serial_enabled` and `auto_update` report effective service behavior. `configured_auto_update` retains the configuration value before command-line overrides. With `--no-serial` both effective flags are false and `POST /api/v1/devices/{target}/flash` returns HTTP 403 before inspecting the target. With `--no-auto-update` alone, discovery and manual flashing remain available.

### Event stream (`GET /api/v1/events`)

Passing `?client=pulse` registers the stream as a `pulse` virtual device; omitting it registers a `web` virtual device. The server sends a `heartbeat` event every 10 seconds. Clients clear live status after 25 seconds without progress and reconnect. On connect it sends `state`, `log` and `devices`. In 0.6 a sensor tick publishes at most one changed snapshot. Keep the previous log until another `log` event arrives. The service sends the full ring when a new entry changes its sequence, even when all 50 slots are occupied. Inventory changes send `devices`. A healthy stream receives `bye` on graceful shutdown. Reconnect on EOF even if the final event was missed.

```text
event: state
data: {"host_name":"archive","quiet":false,"metrics":{...},"overlay":null}

event: log
data: [{"seq":12,"level":"ok","key":"backup","text":"Archive verified","at_unix_ms":1760000010000}]

event: devices
data: {"devices":[...],"ports":[...]}

event: bye
data: {}
```

Replace the matching view on each event. `log` sends the full 50-entry history on every frame, so appending would duplicate entries.

### Device settings (`POST /api/v1/devices/{id}/config`)

In 0.6 a device config patch must contain at least one recognized field and no unknown fields. Use a valid device scope (`[A-Za-z0-9._-]`, 1–64 bytes), including for a disconnected board. A `face` is a token of 1–32 ASCII letters, digits, dots, underscores or hyphens. The service validates the whole patch and available key capacity before applying it together. An invalid field leaves all preferences alone. A later file-write failure returns HTTP 500 with `applied: true` and `saved: false`.

POST a JSON object with `Content-Type: application/json`, using the live chip ID (`devices[].id`) from `GET /api/v1/devices`. Omitted fields stay unchanged. JSON `null` removes an override, so `{"quiet":null}` follows the global setting again. Both `brightness` (`0..=100`) and `brightness_raw` (`0..=255`) are mutually exclusive (`400` if both are sent).

```json
{"brightness":50,"rotation":90,"face":"spark","quiet":false}
```

Response (`200` on success, `500` if applied in RAM but saving `suzu.toml` failed):

```json
{"applied":true,"saved":true,"config_path":"/var/lib/suzu/alice/suzu.toml"}
```

Read `applied` and `saved` separately: an instance with no config path returns `200` with `saved: false`, while a write error returns `500` with `applied: true`, `saved: false`, and an `error` message.

[Back to Suzu](../README.md) · [Example producers](../examples/README.md) · [Hardware guide](hardware.md) · [Board guide](bring-your-own-device.md)

## Admission, observations and compatibility

A single CLI verb rejects CR and LF in its assembled arguments. Use stdin, the MCP command tool or the command endpoint for an intentional multiline batch. Each line still has its own result. Origin checks precede body extraction across every POST route. The two flash routes keep their separate requirements for an approval plan.

The info response includes `last_sample_age_ms`, initially null. Unchanged samples also refresh this observation. Health reports reachability. Doctor warns about stale telemetry. With serial discovery enabled, `last_serial_scan_age_ms` measures time since the last completed scan and starts at null. An empty successful scan counts. `serial_error` reports a failed scan until recovery or a worker failure for 30 seconds. Doctor warns if a scan is more than ten seconds overdue or a serial error is present. Pulse requires a valid event or numeric heartbeat to refresh its stream deadline. A preference response for a face can include `face_support` with `supported`, `incompatible` or `unknown`. These describe the known capabilities at request time. An offline preference may be applied to RAM and saved without an attached screen.

Update history preserves `state` and adds `transfer` and `boot`. An interrupted write can leave uncertain transfer evidence. Boot can be `unobservable`, `awaiting`, `confirmed` or `window_elapsed`. Only a unique matching chip, board and version within 30 seconds confirms boot. A later confirmation preserves the original transfer evidence. Inspect an uncertain device before considering another write.

For legacy raw progress, label or ID takes precedence. Percentage-only and state-only values use TASK. WAIT is accepted as waiting. Unsigned decimal percentages with an optional percent sign round to the nearest integer and clamp at 100. A legacy named key uses its suffix as the label for numeric progress and its value for text. The count alone never creates an activity. Rich activity continues to win.

Local finite HTTP responses and individual Pulse events have a 4 MiB limit. The client accepts HTTP/1.0 or HTTP/1.1 with bounded headers, explicit length, connection close or chunked transfer without trailers. Pulse validates HTTP success and the event stream media type, with a deadline for complete events. Stdin batches and individual MCP lines have a 2 MiB limit. An oversized RPC line is discarded through its newline and the next request is processed.
