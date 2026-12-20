<div align="center">

<img src="res/suzu-mascot.png" alt="Suzu mascot" width="96" height="96">

# Suzu (鈴)

**A tiny, plug-and-play presence display service for any computer.**

</div>

Plug a cheap USB display into a server or workstation — or open a console monitor with `suzu pulse` — and get useful machine status and timed service alerts out of the box, with zero configuration.

## How it works

1. **Install and run the service:** `suzu serve` (loopback `127.0.0.1:7899`, zero config).
2. **Plug in a supported USB display:** `suzu list` shows live and candidate devices; `suzu setup` fingerprints and flashes new or outdated boards safely (or `suzu setup auto`). Confirmed Suzu devices auto-update hands-free when newer firmware is embedded.
3. **Monitor mode:** Connected displays immediately show hostname, CPU, RAM, disk, GPU (Windows PDH, Linux AMD/DRM sysfs, Linux NVIDIA `nvidia-smi`), and any custom metrics.
4. **Idle mode:** When the host powers down or `suzu serve` stops while USB power remains, displays glide into a quiet ambient idle animation while keeping the server name in RAM until power is lost or the device is unplugged. Fresh power-on starts in unnamed idle.
5. **Timed event overlays:** Any script, cron job, service, or AI agent can emit an event that briefly overrides monitor mode and returns cleanly:
   ```sh
   suzu warn cpu.load 96
   suzu ok backup "Finished in 42s"
   suzu run backup -- restic backup /data
   ```
6. **Zero-hardware displays:** Run `suzu pulse` for a dynamically resizing full-screen console monitor, or open `http://127.0.0.1:7899/app/` for the live web app and virtual display.

## Install

### Linux (`x86_64`, 32-bit `i686`, `aarch64` — Debian, Ubuntu, Arch/CachyOS, Alpine)

```sh
curl -fsSL https://raw.githubusercontent.com/sylin-org/suzu/main/packaging/linux/install.sh | sh
```

Or from a downloaded release tarball (installs `/usr/local/bin/suzu`, udev rules, `suzu-hw` group, and enables `suzu@<user>.service`):

```sh
tar -xzf suzu-linux-x86_64.tar.gz && cd suzu-linux-x86_64 && ./install.sh
```

Uninstall cleanly with `./install.sh --uninstall`.

### Windows (`x86_64`)

```powershell
.\packaging\windows\install.ps1 -AutoStart
```

Installs `suzu.exe` into `%LOCALAPPDATA%\Programs\Suzu`, adds it to your user `PATH`, and (with `-AutoStart`) registers a login task. Uninstall with `-Uninstall`.

### npm (`@sylin-org/suzu`)

```sh
npm install -g @sylin-org/suzu
suzu serve
```

## Build from Source & Cross-Compile

Prebuilt C++ board firmwares are already committed under `firmware/dist/` and embedded into the `suzu` binary, so you only need Rust (plus Docker if cross-building Linux targets).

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

All build scripts stage stripped binaries, release archives, and `SHA256SUMS.txt` into `dist/` and **automatically clean up Rust's `target/` directory** so it doesn't leave gigabytes of build artifacts behind (pass `-KeepTarget` / `--keep-target` to retain it):

```powershell
# Windows: build host binary & clean target/
.\scripts\build.ps1

# Windows: build the full fleet (windows-x86_64 + linux-x86_64 + 32-bit linux-i686)
.\scripts\build.ps1 -Target fleet

# Windows: build all targets (adds linux-aarch64)
.\scripts\build.ps1 -Target all

# Reclaim target/ (and Docker/PlatformIO build caches with -PurgeCaches)
.\scripts\build.ps1 -CleanOnly -PurgeCaches
```

```sh
# Linux: build host release, fleet (x86_64 + i686), or all targets
./scripts/build.sh
./scripts/build.sh --target fleet
./scripts/build.sh --target all
./scripts/build.sh --clean-only --purge-caches
```

Linux targets are built inside `rust:slim-bookworm` (Debian 12, glibc 2.36), so a single `linux-x86_64` binary runs on Debian 12/13, Ubuntu 22.04+, and Arch/CachyOS, and `linux-i686` targets 32-bit x86 machines (like Intel Atom thin clients and laptops).

### 3. Publish a Release (GitHub, crates.io, npm)

All publish commands run in **Plan (dry-run) mode by default** and require `--execute` to make remote changes:

```powershell
# 1. Build all targets into dist/
.\scripts\build.ps1 -Target all

# 2. Bake dist/ SHA-256 hashes into npm checksums.json, run launcher tests, and pack .tgz
.\scripts\publish.ps1 prepare-npm

# 3. Verify crates.io package (stages boards.toml + firmware/dist/* automatically, cleans up after)
.\scripts\publish.ps1 crate                # dry-run
.\scripts\publish.ps1 crate --execute      # publish to crates.io

# 4. Create draft GitHub Release, inspect, then publish
.\scripts\publish.ps1 github               # plan
.\scripts\publish.ps1 github --execute     # create draft release

# 5. Publish checksum-bound @sylin-org/suzu to npm (verifies GitHub Release exists first)
.\scripts\publish.ps1 npm                  # plan (supports repo-local local/.npmrc)
.\scripts\publish.ps1 npm --execute --otp 123456
```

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
