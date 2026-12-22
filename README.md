<div align="center">

<img src="res/suzu-mascot.png" alt="Suzu mascot" width="96" height="96">

# Suzu (鈴)

**A tiny, plug-and-play presence display service for any computer.**

[![CI](https://github.com/sylin-org/suzu/actions/workflows/ci.yml/badge.svg)](https://github.com/sylin-org/suzu/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/sylin-org/suzu)](https://github.com/sylin-org/suzu/releases/latest)
[![crates.io](https://img.shields.io/crates/v/suzu)](https://crates.io/crates/suzu)
[![npm](https://img.shields.io/npm/v/%40sylin-org%2Fsuzu)](https://www.npmjs.com/package/@sylin-org/suzu)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

Plug a cheap USB display into a server or workstation — or open a console monitor with `suzu pulse` — and get live machine status and timed service alerts out of the box, with zero configuration.

## How It Works

1. **Install and run the service:** `suzu serve` binds `127.0.0.1:7899` with zero config.
2. **Plug in a supported USB display:** `suzu list` shows live and candidate ports. New or non-Suzu boards are never flashed blindly — confirm once via `suzu setup`, `suzu setup auto`, or the **Flash** button in `/app/`. Confirmed Suzu devices auto-update hands-free whenever newer firmware is embedded.
3. **Monitor mode:** Connected displays immediately show hostname, CPU, RAM, disk, GPU (Windows PDH, Linux AMD/DRM sysfs, Linux NVIDIA `nvidia-smi`), and any custom metrics — with immediate in-place hot-number blinking at ≥ 90% (configurable via `[alerts]` in `suzu.toml`, plus black/orange annunciator panes on color displays) instead of covering the screen.
4. **Idle mode:** When the host powers down or `suzu serve` stops while USB power remains, displays glide into an ambient idle animation while retaining the server name in RAM until power is lost or the board is unplugged. Fresh power-on starts in unnamed idle.
5. **Hardware controls (RAM-only devices, host-persisted):** Supported boards with physical buttons (`esp32-tdisplay`: `GPIO 0` rotation + `GPIO 35` face; `esp8266-oled`: `FLASH`/`GPIO 0` rotation) report changes back to `suzu serve`, which syncs `/app/` live and saves per-device choices atomically to `suzu.toml` (`%APPDATA%\suzu\suzu.toml` on Windows, `~/.config/suzu/suzu.toml` on Linux/macOS) — zero flash wear on the display itself.
6. **Work in progress & timed event overlays:** Any script, build, cron job, or AI agent can report live progress (with optional percentage or `wait` state — auto-expiring after 30 s if the producer disappears) and emit timed completion alerts:
   ```sh
   suzu progress backup 42% "Uploading snapshots"
   suzu progress agent wait "Approve deploy?"
   suzu progress backup done "Finished in 42s"
   suzu run backup -- restic backup /data    # transparent even if suzu serve is stopped
   suzu warn cpu.load 96
   ```
7. **Zero-hardware displays & offline demo:** Run `suzu demo` (or `suzu demo --web`) to try the full monitoring, progress, hot-blinking, overlay, recovery, and idle sequence offline with zero hardware and zero changes to your live daemon or `suzu.toml`. For live hosts, run `suzu pulse` (or `suzu pulse <ssh-host>` over loopback SSH) or `suzu launch` to open `http://127.0.0.1:7899/app/`.

## Try Suzu Without Hardware

```sh
suzu demo           # opens the live Pulse TUI against an isolated synthetic host
suzu demo --web     # opens the /app/ web dashboard (switch faces: Aurora, Spark, Focus, Slate)
```

`suzu demo` binds an ephemeral loopback port (`127.0.0.1:0`), skips serial discovery, and never touches `suzu.toml` — safe to run even beside a live `suzu serve`. Each 24-second loop walks through:
1. **Normal monitoring** — calm CPU, RAM, Disk, and GPU readings + rolling sparklines.
2. **Work in progress** — determinate build progress (`25% → 58%`), preempted by an agent `waiting` for approval (`Approve deploy?`), then finishing with a timed `ok` overlay (`Release ready`).
3. **Hot threshold & warning** — CPU jumps to `94%` (blinking numeral + black/orange pane) alongside a timed `warn` overlay.
4. **Recovery & idle** — CPU cools, hot indicator clears, `ok` recovery flashes, then enters quiet/idle mode before looping.

Ready to connect scripts, builds, backups, or coding agents? See the copy-pasteable local recipes in [`examples/`](examples/README.md).

## Supported Displays

All official board firmwares are native C++17 (WiFi/Bluetooth disabled, RAM-only) and auto-embedded from [`devices/`](devices/) directly into the `suzu` binary. Want to add your own display? See [`docs/bring-your-own-device.md`](docs/bring-your-own-device.md) — drop-in `devices/` overlays work with zero Rust recompilation and double as ready-to-PR board packs.

| Board ID | Hardware | Built-in Face | Highlights |
| --- | --- | --- | --- |
| `esp8266-oled` | ESP8266 + 128×64 dual-color SSD1306 OLED | **Slate** | Adaptive 3↔4 row GPU layout, pixel-exact ProFont 12 spine with smooth 1 px marquee & 5 s end holds, ±1 px burn-in orbit, `FLASH` (`GPIO 0`) button cycles `0°/90°/180°/270°` rotation & persists to `suzu.toml` |
| `esp32-tdisplay` | LilyGO T-Display ESP32 (240×135 ST7789 TFT) | **Aurora**, **Spark**, **Focus** | Physical buttons cycle rotation (`GPIO 0`: `0°/90°/180°/270°`, adaptive landscape/portrait) and faces (`GPIO 35`: `aurora`/`spark`/`focus`), persisted to `suzu.toml` automatically, midnight aurora idle, WiFi/BT stripped |
| `rp2040-matrix` | Waveshare RP2040 5×5 WS2812 RGB Matrix | **Lake** | Load-reactive fireflies (speed & color track `sys.*`), dynamic water glow, expanding overlay ripples, hands-free UF2 updates |
| *(no hardware)* | Any terminal or browser | **Pulse** / **`/app/`** | Full-screen `suzu pulse` TUI (local or over SSH); zero-build Sylin Night-Garden `/app/` web app (At a glance, Displays, Status, Settings, About) |

## Install

### Linux (`x86_64`, 32-bit `i686`, `aarch64`)

Works on Debian 12/13, Ubuntu 22.04+, Pop!_OS, Arch/CachyOS, Fedora, Bluefin / Fedora Atomic (SELinux Enforcing), Alpine, and Void Linux (`systemd`, `OpenRC`, or `runit`):

```sh
curl -fsSL https://raw.githubusercontent.com/sylin-org/suzu/main/packaging/linux/install.sh | sh
```

Or from a downloaded release tarball (installs `/usr/local/bin/suzu`, udev rules, `suzu-hw` group, SELinux label, and enables `suzu@<user>.service`):

```sh
tar -xzf suzu-linux-x86_64.tar.gz && cd suzu-linux-x86_64 && ./install.sh
```

Uninstall cleanly with `suzu install --uninstall` (or `./install.sh --uninstall`).

### Homebrew (Linux / Bluefin / Fedora Atomic)

```sh
brew install sylin-org/tap/suzu
suzu install    # explains what your OS needs (udev, SELinux, systemd) and offers to run with sudo
```

### Windows (`x86_64`)

```powershell
irm https://raw.githubusercontent.com/sylin-org/suzu/main/packaging/windows/install.ps1 | iex
```

Or run `suzu install` from any downloaded `suzu.exe` (no Administrator rights needed — installs into `%LOCALAPPDATA%\Programs\Suzu`, updates your User `PATH`, creates the **Suzu Dashboard** Start Menu shortcut, and optionally registers a login task; `--uninstall` removes everything cleanly).

### Cargo (`crates.io`) — Linux, FreeBSD, macOS, Windows

```sh
cargo install suzu
suzu install    # optional: set up udev/rc.d/PATH/background service interactively
```

Self-contained — includes the `/app/` web UI, all `devices/*/` manifests, and embedded C++ board firmwares. On FreeBSD, `suzu install` adds your user to `dialer` and registers a native `/usr/local/etc/rc.d/suzu` service.

### npm (`@sylin-org/suzu`)

```sh
npm install -g @sylin-org/suzu
suzu install    # optional: set up OS permissions & background service
suzu serve

# Or run on demand without installing globally:
npx @sylin-org/suzu pulse
```

## Commands

| Command | Purpose |
| --- | --- |
| `suzu serve [--no-ui] [--no-auto-update] [--config PATH] [--devices-dir DIR] [--firmware-dir DIR]` | Run the loopback daemon on `127.0.0.1:7899` |
| `suzu demo [--web] [--no-open] [--once]` | Try Suzu offline without hardware (isolated ephemeral server + synthetic storyboard on Pulse or `/app/`) |
| `suzu launch [--host URL]` | Open the Suzu web UI (`/app/`) in your default browser when available |
| `suzu pulse [this \| <ssh-host>]` | Full-screen responsive terminal monitor (local or over loopback SSH tunnel) |
| `suzu install [--dry-run] [--yes] [--uninstall]` | Transparent OS setup (udev/SELinux/systemd/OpenRC on Linux, `dialer` + `rc.d` on FreeBSD, PATH/Start Menu on Windows, LaunchAgent on macOS) |
| `suzu doctor [--devices-dir DIR]` | Check daemon health, `PATH`, board overlays, and serial permissions/conflicts |
| `suzu list` | List live Suzu devices and candidate/busy ports |
| `suzu boards [--devices-dir DIR]` | List all supported boards (built-in + local overlay directories) |
| `suzu validate [PATH] [--firmware-src DIR]` | Validate board packs offline (manifest, capabilities, binary magic, overlay load, firmware source version) |
| `suzu setup` / `suzu setup auto` / `suzu setup --probe-only` | Safe silicon-verified onboarding, flashing, and tuning |
| `suzu progress <id> [pct%\|wait\|done\|fail\|clear] [label…]` | Report ephemeral work in progress (`waiting` beats `running`, 30 s TTL, auto-returns to monitoring) |
| `suzu info\|ok\|warn\|error <key> [text…]` | Emit a timed overlay event |
| `suzu set <key> <value…>` / `suzu del <key>` | Set or clear a custom monitor metric |
| `suzu run <key> -- <command…>` | Transparent command wrapper; shows live progress + `done`/`fail` overlay (runs normally if daemon is offline) |
| `suzu state` / `suzu log` / `suzu quiet on\|off` | Inspect state, recent 50 events, or toggle quiet mode |
| `suzu mcp` | Lightweight stdio MCP server (`suzu_cmd`) |
| `suzu -` | Execute newline-delimited commands from stdin |

## HTTP API & MCP

`suzu serve` listens on loopback only (`127.0.0.1:7899`) and splits the API (`/api/v1/*`) from the optional static web app (`/app/*`, disable with `--no-ui`). See [`docs/protocol.md`](docs/protocol.md) for the full wire and HTTP reference.

- `GET /api/v1/info` — service version, uptime, config path, loaded boards, and overlay status
- `GET /api/v1/state` — current hostname, metrics, quiet flag, and active overlay
- `GET /api/v1/log` — recent 50-event ring buffer
- `GET /api/v1/devices` — live devices and candidate/busy/updating USB ports
- `GET /api/v1/events` — Server-Sent Events stream (`state`, `log`, `devices`)
- `POST /api/v1/cmd` — execute newline-delimited commands (`warn disk.root 94%`)
- `POST /api/v1/devices/{id}/id` — visually identify a physical unit for 3 s
- `POST /api/v1/devices/{id}/config` — update per-device brightness, rotation, face, or quiet mode (persisted to `suzu.toml`)
- `POST /api/v1/devices/{target}/flash` — silicon-verify and flash a port or device
- `suzu mcp` — stdio MCP server exposing the same command grammar as `suzu_cmd`

## Build from Source & Cross-Compile

Prebuilt C++ board firmwares are committed under `devices/<board-id>/` and embedded into the `suzu` binary, so you only need Rust (plus Docker for Linux cross-builds).

### 1. Set up the dev environment

```powershell
# Windows (pass -WithFirmware to also install PlatformIO)
.\scripts\setup-dev.ps1
```

```sh
# Linux (pass --with-firmware for PlatformIO, --with-i686 for 32-bit cross deps)
./scripts/setup-dev.sh
```

### 2. Build release binaries & clean `target/`

All build scripts stage stripped binaries, release archives, and `SHA256SUMS.txt` into `dist/` and **automatically clean up Rust's `target/` directory** afterwards (pass `-KeepTarget` / `--keep-target` to retain it):

```powershell
.\scripts\build.ps1                       # Windows x86_64 release & clean target/
.\scripts\build.ps1 -Target fleet         # windows-x86_64 + linux-x86_64 + 32-bit linux-i686
.\scripts\build.ps1 -Target all           # Adds linux-aarch64
.\scripts\build.ps1 -CleanOnly -PurgeCaches
```

```sh
./scripts/build.sh                        # Host Linux release & clean target/
./scripts/build.sh --target fleet         # linux-x86_64 + 32-bit linux-i686
./scripts/build.sh --target all           # Adds linux-aarch64
./scripts/build.sh --clean-only --purge-caches
```

Linux targets compile as **fully static musl binaries** (`x86_64-unknown-linux-musl`, `i686-unknown-linux-musl`, `aarch64-unknown-linux-musl`) with zero `libudev` or glibc runtime dependencies — one binary runs across **Alpine Linux**, Debian 12/13, Ubuntu, Fedora / Bluefin, Arch / CachyOS, and 32-bit x86 hardware (such as Intel Atom thin clients and laptops).

### 3. Publish a Release (GitHub, crates.io, npm, Homebrew)

All publish commands run in **Plan (dry-run) mode by default** and require `--execute` to touch remote registries:

```powershell
.\scripts\build.ps1 -Target all
.\scripts\publish.ps1 prepare-npm         # Bake SHA-256 checksums, run launcher tests, npm pack
.\scripts\publish.ps1 crate               # Dry-run crates.io package & verify (--execute to publish)
.\scripts\publish.ps1 github              # Print GitHub Release plan (--execute to create draft)
.\scripts\publish.ps1 npm                 # Print npm plan (--execute to publish; checks GitHub Release first)
.\scripts\publish.ps1 homebrew            # Print Homebrew tap formula plan (--execute to update ../homebrew-tap)
```

## Architecture

Suzu is a single-binary **5-context DDD monolith** — see [`DESIGN.md`](DESIGN.md), [`docs/protocol.md`](docs/protocol.md), [`docs/compatibility.md`](docs/compatibility.md), and [`examples/README.md`](examples/README.md).

- **`snapshot`** — Pure in-memory state core (`watch<Arc<Snapshot>>`): hostname, expiring metrics, severity-aware timed overlay, 50-event ring, per-device config.
- **`sensor`** — Built-in OS metrics capture (CPU, RAM, disk, Windows/Linux GPU).
- **`ingest`** — Loopback HTTP API (`/api/v1/*`), optional static web app (`/app/*`), command parser, MCP.
- **`device`** — Embedded `devices/*/board.toml` manifest + local `devices/` runtime overlays, USB discovery, silicon-fingerprinted flashing & auto-update, active device handlers (USB serial, SSE streams, `suzu pulse`).
- **`composer`** — Watches `Snapshot` and dispatches rate-quantized, capability-filtered deltas to active devices.

## License

MIT. See [`LICENSE`](LICENSE).
