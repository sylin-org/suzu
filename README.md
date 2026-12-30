<div align="center">

<img src="res/suzu-mascot.png" alt="Suzu mascot" width="96" height="96">

# Suzu (鈴)

See what your computer is doing at a glance.

[![CI](https://github.com/sylin-org/suzu/actions/workflows/ci.yml/badge.svg)](https://github.com/sylin-org/suzu/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/sylin-org/suzu)](https://github.com/sylin-org/suzu/releases/latest)
[![crates.io](https://img.shields.io/crates/v/suzu)](https://crates.io/crates/suzu)
[![npm](https://img.shields.io/npm/v/%40sylin-org%2Fsuzu)](https://www.npmjs.com/package/@sylin-org/suzu)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

Suzu shows CPU, memory, disk, and optional GPU readings alongside active tasks, status badges, and timed alerts. View them on a USB display or in a local browser dashboard. For a full-screen terminal view, use `suzu pulse` locally or over SSH.

One native binary includes the web app, flasher, and firmware for three boards. Suzu listens on loopback and runs offline without accounts, cloud services, or a database. Live readings, tasks, badges, and the last 50 events stay in RAM. Scripts and coding agents can send updates through the CLI, stdin, local HTTP, or stdio MCP (`suzu mcp`).

[Quick start](#quick-start-no-hardware-needed) · [Install](#install) · [USB displays](#use-a-usb-display) · [Hardware guide](docs/hardware.md) · [Recipes](examples/README.md) · [Configuration](docs/configuration.md) · [Operations & security](docs/operations.md) · [Protocol](docs/protocol.md)

## Quick start (no hardware needed)

**Try Suzu offline.** Run `suzu pulse --demo` or, from the repository root, `cargo run --locked --bin suzu -- pulse --demo`. The 30-second loop shows a backup, rising CPU load, an approval request, alerts, quiet mode and reconnect. It uses sample data without starting a service, reading settings or touching USB. Press `q`, Esc or Ctrl+C to leave.

### Show a real task

[Install Suzu](#install) and put `suzu` on your `PATH`. If the service is already running, use it for your task or [try 0.6 separately](docs/operations.md#try-06-alongside-a-running-service). Otherwise, start one in a terminal.

- **Without USB displays** — Run `suzu serve --no-serial` to skip serial discovery and refuse firmware writes.
- **With USB displays** — Run `suzu serve`. Suzu can update confirmed ESP displays automatically. If you use other USB adapters, review [port exclusions](docs/operations.md#passive-serial-discovery-safety-ups-zigbee-gps-hosts) first.

Open the [local dashboard](http://127.0.0.1:7899/app/) with `suzu launch` or run `suzu pulse` in a second terminal. Press `q` or `Esc` to leave Pulse.

In a free terminal, wrap a command you already run. For example, in a Rust project run the test suite.

```sh
suzu run tests -- cargo test
```

The command keeps its usual terminal input, output and exit status. Watch Suzu show the task, announce the result briefly and return to host readings. For a check without a project, try `suzu run check -- ping -c 5 127.0.0.1` on Unix or `suzu run check -- ping -n 5 127.0.0.1` on Windows.

A hook can report a wait or percentage under the same task ID. Here’s how a wrapped test run changes on screen.

| What happens | What you see |
| --- | --- |
| The command starts | A running activity alongside host readings |
| A hook sends `suzu progress tests wait Review` | Review takes priority until the task resumes or expires |
| The producer sends `suzu progress tests 80% Checking` | The same task resumes at 80% |
| The command exits | A short success or failure alert, then monitoring |

### Try a simulated backup

Use the dashboard to compare the Slate, Aurora, Spark and Focus previews. These updates appear on all connected displays for this service.

With either view open, run these commands **one at a time** in a free terminal. Watch the padlock appear, the backup pause for input, and the completion alert take over. The commands only report status. They leave your files untouched.

```sh
suzu badge lock
suzu progress backup 42% "Copying photos"
suzu progress backup wait "Connect the archive drive"
suzu progress backup 85% "Verifying files"
suzu progress backup done "Backup complete"
suzu badge lock off
```

To watch a remote server running Suzu over your own SSH connection, run `suzu pulse user@server` (requires non-interactive SSH login and `AllowTcpForwarding` on the remote host). If you cloned this repository, you can also run the simulated workflows in [examples/](examples/README.md).

## Install

Download the [latest stable release](https://github.com/sylin-org/suzu/releases/latest). Run `suzu --version` to check your binary and `suzu doctor` to compare the CLI and service versions. See the [upgrade notes](docs/compatibility.md#release-and-development-builds) if you already use Suzu.

### Native executable

Download the [release archive](https://github.com/sylin-org/suzu/releases) for your platform, verify it against `SHA256SUMS.txt`, extract it, and run the binary directly (it works offline too). Put the binary on your `PATH` to use the shorter `suzu` commands below.

On Windows x86-64, extract `suzu-windows-x86_64.zip` and run it from that folder in PowerShell:

```powershell
.\suzu.exe serve
```

Linux archives are available for `x86_64`, `i686`, and `aarch64`. On Linux x86-64, run the following commands.

```sh
tar -xzf suzu-linux-x86_64.tar.gz
cd suzu-linux-x86_64
./suzu serve
```

### Package managers

Package managers need network access during installation. The [npm launcher](packaging/npm/README.md) uses Node.js 18+ to download and start the native binary.

| Method | Command |
| --- | --- |
| Cargo on Windows, Linux, macOS, or FreeBSD | `cargo install suzu` |
| Homebrew on Linux | `brew install sylin-org/tap/suzu` |
| npm on Windows, Linux or FreeBSD | `npm install -g @sylin-org/suzu` |
| Run Pulse against an already-running service via npm | `npx @sylin-org/suzu pulse` |

On FreeBSD x86-64, you can also extract `suzu-freebsd-x86_64.tar.gz` and run the included executable. On macOS, build from source with `cargo install suzu`.

### Optional system setup

**SteamOS.** Use the normal Linux archive with SteamOS-aware setup. The
0.6.1 release predates this support. From the extracted archive, as the
desktop user, preview the destination before applying.

```sh
./suzu install --dry-run --user "$(id -un)"
sudo ./suzu install --yes --user "$(id -un)" --use-default-config
/opt/suzu/bin/suzu doctor
```

Use `--use-default-config` only for a new installation with defaults.
For existing preferences, run `./suzu install --user "$(id -un)"` from
the desktop account and follow the prompts. Check for `/opt/suzu/bin/suzu`
in the plan. The root-owned binary is on SteamOS's persistent offload.
The unit waits for that mount and retains configuration in
`/var/lib/suzu/<user>/`. The installer keeps the USB rule and login PATH
through atomic updates using `/etc/atomic-update.conf.d/sylin-suzu.conf`.
Open a new login shell or use the absolute path over SSH. Recheck
`suzu doctor` after an update. Use `/opt/suzu/bin/suzu install --uninstall`
for removal. Keep image protection enabled.

On Guix System, use the [Guix package and Shepherd service](docs/operations.md#guix-system) included in static Linux release archives. For a per-user CLI, run `guix package -f suzu.scm` in the extracted directory.

For the service managers below, run `suzu install --dry-run` to inspect the changes, then run `suzu install` to apply them. From an extracted archive, run `.\suzu.exe` or `./suzu` in place of `suzu`.

| System | What `suzu install` configures |
| --- | --- |
| Windows | Native Windows Service (`Suzu`) running at boot with `--service` (Administrator), or a zero-admin per-user install (`--no-service`) with PATH and a Start menu shortcut. |
| Linux | `suzu-hw` group, USB permissions (`60-suzu.rules`), SELinux binary label where enforcing, and a systemd (`suzu@<user>.service`), OpenRC, or runit service. |
| FreeBSD | `dialer` group membership and an `rc.d` service (`/usr/local/etc/rc.d/suzu`). |
| macOS | A per-user LaunchAgent (`~/Library/LaunchAgents/org.sylin.suzu.plist`). |

Pass `--no-service` to skip background service setup, or run `suzu install --uninstall` to remove what `suzu install` installed (your `suzu.toml` is preserved). Standalone bootstrap scripts are also included at [packaging/linux/install.sh](packaging/linux/install.sh) (systemd, OpenRC and runit) and [packaging/windows/install.ps1](packaging/windows/install.ps1) (zero-admin user install with optional logon task); see [operations and security](docs/operations.md) for service accounts, hardening, and logs.

### Verified operating systems

Suzu has been tested with USB displays and automatic firmware updates on:

- Windows 11
- Alpine Linux, Bluefin (Fedora Atomic), CachyOS (Arch Linux), Debian, NixOS, Pop!_OS, Ubuntu, and Void Linux
- FreeBSD 15.2

## Report tasks, badges, and alerts

### Tasks and command wrapping

In 0.6, `suzu renew backup` extends a live activity without changing its state, label or percentage. A wrapped task can report `wait` using the wrapper’s ID and send `progress` again to resume.

Reusing the same activity ID updates that task in place. A `wait` state outranks running tasks so an approval prompt or manual check (such as connecting a drive or approving an agent edit) stays visible while the originating tool handles the decision. Long-running tasks expire unless refreshed within 30 seconds. Use `fail` to end a task with an error alert, or `clear` to remove it without an alert.

To wrap any command directly, run `suzu run tests -- cargo test`. Suzu reports start and finish, refreshes the activity every 10 seconds, and still runs the command if `suzu serve` is offline. Because up to the first 48 UTF-8 bytes of the command line appear as the label, keep secrets out of wrapped arguments. See [examples](examples/README.md) for backup, build, and AI-agent hooks, and [protocol](docs/protocol.md#5-producer-commands) for `suzu run` exit codes and `suzu mcp` setup.

### Status badges

Badges mark ongoing conditions until you turn them off or they expire (10 minutes by default). Suzu attaches no built-in meaning to any icon, so your scripts decide what each symbol stands for.

```sh
suzu badge lock      # show or renew the padlock
suzu badge alert     # show or renew the alert badge
suzu badge           # list active badges and remaining lifetimes
suzu badge lock off  # remove one badge
suzu badge clear     # remove all badges
```

Running `suzu badge <name>` again refreshes its timer without logging an event or changing icon order. Badges stay in RAM, clear on restart, and up to 8 can be active at once.

| Badge | Aliases | Example uses |
| --- | --- | --- |
| `lock` | `padlock` | VPN active, encrypted volume unlocked, restricted mode |
| `alert` | `exclamation`, `warn`, `warning` | Attention required, degraded state |
| `bell` | (none) | Pending notification or inbox item |
| `sync` | `reload`, `refresh` | Sync or replication active |
| `eye` | `watch` | Watching logs, recording, observation active |
| `bolt` | `zap`, `lightning` | High-power mode, charging, external power |
| `heart` | `health` | Service healthy, heartbeat present |
| `wrench` | `tool`, `tools` | Maintenance mode |

Each display adapts badges to its screen: ESP8266 Slate fits up to 3 icons beside the hostname (sliding on overflow), ESP32 T-Display shows tinted icons in the header (also sliding on overflow), RP2040 Matrix rotates them in the top two corners, and Pulse and `/app/` list every active badge with its remaining lifetime.

### Alerts, custom metrics, and quiet mode

| What you want | Command |
| --- | --- |
| Show a short message | `suzu ok backup "Archive verified"` |
| Warn about a problem | `suzu warn storage "Low space"` |
| Show a status badge (expires in 10 min) | `suzu badge lock` or `suzu badge lock off` |
| Show a custom reading in the dashboard | `suzu set backup.age "12 minutes"` |
| Remove the reading | `suzu del backup.age` |
| Dim supported displays or resume normal brightness | `suzu quiet on` or `suzu quiet off` |
| Read current state or recent events | `suzu state` or `suzu log` |

Events stay on screen for 6 seconds by default, and lower-severity events go to the log without interrupting a more serious message. When CPU, memory, disk, or GPU usage hits 90%, supported displays highlight the reading in place until it drops to 85% or below. See [configuration](docs/configuration.md) to adjust thresholds, disk selection, TTLs, and timing.

## Use a USB display

Supported boards are inexpensive off-the-shelf USB modules. You need no soldering, Python, `esptool`, or IDE: flashing is built into `suzu`, firmware for all three boards is bundled inside the binary, and flashing is reversible if you later want Arduino or MicroPython back on the board. You can plug in multiple displays at once. The dashboard previews the OLED and TFT faces. The Lake light patterns require a physical Matrix.

| Board ID | Hardware | What you see |
| --- | --- | --- |
| `esp8266-oled` | NodeMCU-style ESP8266 with 0.96" 128×64 SSD1306 OLED (SDA GPIO 14 / D5, SCL GPIO 12 / D6) | Slate shows the hostname, progress bar, up to 3 badges, and 3 or 4 readings. The FLASH button rotates the view. |
| `esp32-tdisplay` | Original LilyGO T-Display ESP32 (1.14" 240×135 ST7789; not T-Display-S3 or S2) | Aurora shows cards, Spark adds history sparklines, and Focus puts the busiest metric front and center, each with header progress and tinted badges. GPIO 0 rotates the view and GPIO 35 switches faces. |
| `rp2040-matrix` | Waveshare RP2040-Matrix (5×5 WS2812 RGB LEDs) | Lake maps system load to moving lights, shows progress along the bottom row, badges in the upper corners, and events as ripples. |

All three boards show progress and badges alongside telemetry. Run `suzu boards` to see firmware versions and their sources, or compare the [bundled versions](docs/compatibility.md#release-and-development-builds).

1. Use a USB data cable and run the service with serial discovery enabled. Run `suzu boards` to check board support.
2. **First-time Matrix setup** — Hold BOOT while plugging in the board. Find the mounted `RPI-RP2` drive in the OS and pass it directly to `suzu setup --port E:` on Windows or `suzu setup --port /mnt/rp2` on Linux, substituting its actual drive or mount path. This also works with another serial board attached. The mounted drive does not appear in `suzu list`.
3. **Serial devices** — Run `suzu list`. A `live` display is ready. For a `candidate` port, verify the board model and port, then run `suzu setup` interactively or click Flash in `/app/`. Suzu checks the chip fingerprint before writing, though a matching USB adapter alone cannot verify display wiring.
4. Click Identify in `/app/` to blink a live unit, then adjust brightness, rotation, or face. Preferences save to `suzu.toml` on the host, including changes made with physical buttons.

Confirmed ESP displays update automatically by default when a newer local firmware image is bundled (disable with `suzu serve --no-auto-update` or `auto_update = false` in `suzu.toml`). Matrix updates require manual selection because BOOTSEL identifies a board family shared by many units. Unplug unrelated boards before using `suzu setup auto`. It can flash unambiguous ESP candidates or a single mounted BOOTSEL drive without prompting. To reboot a Matrix over serial, select its port explicitly with `--port <PORT>`. To inspect a port without writing flash, run `suzu setup --probe-only --port <PORT>` (probing can reset ESP boards).

If USB power stays on after the host shuts down or goes silent for 30 seconds, the display drops into an idle animation while keeping the hostname in RAM until power is lost. See [the hardware guide](docs/hardware.md) for exact buying notes, pinouts, first-time RP2040 flashing, OS USB drivers, and blank-screen recovery.

## Command reference

The demo, JSON output, health checks and simulator are available starting with Suzu 0.6.0. Use each command’s `--help` output to check its flags.

Run `suzu --help` to list commands or `suzu <command> --help` for options. Client commands connect to `127.0.0.1:7899` unless you pass `--host <addr>`.

| Task | Commands |
| --- | --- |
| Run locally | `serve`, `launch`, `pulse` |
| Try the offline walkthrough | `suzu pulse --demo` |
| Read JSON | `suzu state --json`, `suzu log --json`, `suzu list --json`, `suzu boards --json`, `suzu doctor --json` |
| Check a running service | `suzu health` or `suzu health --json` for a quick probe. `suzu doctor --check` also checks the local installation. |
| Inspect simulated wire traffic | `suzu validate --simulate` for all packs under `devices/` or `suzu validate devices/my-board --simulate` for one pack |
| Set up or inspect the host | `install`, `doctor` |
| Manage displays and packs | `boards`, `list`, `setup`, `validate` |
| Report work | `progress`, `run`, `renew` (0.6) |
| Show status badges | `badge` (`lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`) |
| Send events | `info`, `ok`, `warn`, `error` |
| Change or inspect state | `set`, `del`, `quiet`, `state`, `log` |
| Connect scripts or AI agents | `suzu -` sends a batch from stdin. `suzu mcp` exposes `suzu_cmd` over stdio. Suzu 0.6 also offers read-only `suzu_state`. |

See the [protocol reference](docs/protocol.md#5-producer-commands) for the full command grammar, HTTP/SSE JSON schemas, and MCP configuration.

## Troubleshooting

| Symptom | First check |
| --- | --- |
| Connection refused | Run `suzu state`. Start `suzu serve` if no service is running. |
| Address already in use | Check whether `suzu install` already started a background service and reuse it. |
| Dashboard unavailable but `suzu state` works | Check whether the service started with `--no-ui`. Pulse and the API still work. |
| A board is missing, busy, or blank | Check the USB data cable (try USB-A to USB-C), close other serial monitors, run `suzu doctor`, and see [hardware troubleshooting](docs/hardware.md#usb-drivers-and-troubleshooting). |
| Preferences disappear after restart | Check `config_path` in `http://127.0.0.1:7899/api/v1/info` and confirm the service user can write there. |

## Reference and development

- [Hardware buying, flashing, and USB troubleshooting](docs/hardware.md) · [Operations, services, and security](docs/operations.md)
- [Configuration](docs/configuration.md) · [Compatibility and upgrades](docs/compatibility.md) · [Protocol, HTTP, SSE, and MCP](docs/protocol.md)
- [Bring your own device](docs/bring-your-own-device.md) · [Shared C++ firmware core](firmware/suzu_core/README.md)
- [Build, test, and package Suzu](docs/building.md) · [Design principles](DESIGN.md) · [Roadmap](ROADMAP.md)
- [MIT license](LICENSE)
