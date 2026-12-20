<div align="center">

<img src="res/suzu-mascot.png" alt="Suzu mascot" width="96" height="96">

# Suzu (鈴)

**A tiny, plug-and-play presence display service for any computer.**

</div>

Plug a cheap USB display into a server or workstation — or open a console monitor with `suzu pulse` — and get useful machine status and timed service alerts out of the box, with zero configuration.

## How it works

1. **Install and run the service:** `suzu serve` (loopback `127.0.0.1:7899`, zero config).
2. **Plug in a supported USB display:** `suzu list` shows live and candidate devices; `suzu setup` fingerprints and flashes new or outdated boards safely (or `suzu setup auto`).
3. **Monitor mode:** Connected displays immediately show hostname, CPU, RAM, disk, GPU, and any custom metrics.
4. **Idle mode:** When the host powers down or `suzu serve` stops while USB power remains, displays glide into a quiet ambient idle animation while keeping the server name in RAM until power is lost or the device is unplugged. Fresh power-on starts in unnamed idle.
5. **Timed event overlays:** Any script, cron job, service, or AI agent can emit an event that briefly overrides monitor mode and returns cleanly:
   ```sh
   suzu warn cpu.load 96
   suzu ok backup "Finished in 42s"
   suzu run backup -- restic backup /data
   ```
6. **Zero-hardware displays:** Run `suzu pulse` for a dynamically resizing full-screen console monitor, or open `http://127.0.0.1:7899/app/` for the live web app and virtual display.

## Commands

| Command | Purpose |
| --- | --- |
| `suzu serve [--no-ui] [--config PATH]` | Run the daemon on `127.0.0.1:7899` |
| `suzu pulse [--host URL]` | Full-screen responsive console monitor |
| `suzu list` | List live Suzu devices and candidate/busy ports |
| `suzu setup` / `suzu setup auto` | Interactive safe device onboarding, flashing, and tuning |
| `suzu info\|ok\|warn\|error <key> [text…]` | Emit a timed overlay event |
| `suzu set <key> <value…>` / `suzu del <key>` | Set or clear a custom monitor metric |
| `suzu run <key> -- <command…>` | Wrap a command; emit start + ok/error overlay automatically |
| `suzu state` / `suzu log` / `suzu quiet on\|off` | Inspect state, recent 50 events, or toggle quiet mode |
| `suzu mcp` | Lightweight stdio MCP server (`suzu_cmd`) |
| `suzu -` | Execute newline-delimited commands from stdin |

## Architecture

Suzu is a single-binary **5-context DDD monolith** — see [`DESIGN.md`](DESIGN.md) and [`docs/protocol.md`](docs/protocol.md).

- **`snapshot`** — Pure in-memory state core (`watch<Arc<Snapshot>>`): hostname, expiring metrics, severity-aware timed overlay, 50-event ring, per-device config.
- **`sensor`** — Built-in OS metrics capture (CPU, RAM, disk, GPU).
- **`ingest`** — Loopback HTTP API (`/api/v1/*`), optional static web app (`/app/*`), command parser, MCP.
- **`device`** — Embedded `boards.toml` manifest, USB discovery, silicon-fingerprinted flashing, active device handlers (USB serial, SSE streams, `suzu pulse`).
- **`composer`** — Watches `Snapshot` and dispatches rate-quantized, capability-filtered deltas to active devices.

## License

MIT. See [`LICENSE`](LICENSE).
