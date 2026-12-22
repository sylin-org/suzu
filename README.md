<div align="center">

<img src="res/suzu-mascot.png" alt="Suzu mascot" width="96" height="96">

# Suzu (鈴)

**See what your computer is doing at a glance.**

[![CI](https://github.com/sylin-org/suzu/actions/workflows/ci.yml/badge.svg)](https://github.com/sylin-org/suzu/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/sylin-org/suzu)](https://github.com/sylin-org/suzu/releases/latest)
[![crates.io](https://img.shields.io/crates/v/suzu)](https://crates.io/crates/suzu)
[![npm](https://img.shields.io/npm/v/%40sylin-org%2Fsuzu)](https://www.npmjs.com/package/@sylin-org/suzu)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

Suzu shows machine health, work in progress, and short alerts on a USB display, in a terminal, or in your browser. Leave a backup running, glance over to check its progress, and see when it finishes or needs your attention.

The native executable includes the web app and firmware for three boards. It runs offline, listens on loopback, and needs no account, database, or cloud service. Live readings, activities, and the last 50 events stay in memory.

[Install](#install) · [Use a USB display](#use-a-usb-display) · [Recipes](examples/README.md) · [Configuration](docs/configuration.md) · [Protocol](docs/protocol.md) · [Build from source](docs/building.md)

## Try it without hardware

Start the loopback service and open either the terminal monitor (`suzu pulse`) or the browser dashboard (`suzu launch` / `http://127.0.0.1:7899/app/`).

```sh
suzu serve          # Starts the local loopback service on 127.0.0.1:7899.
suzu pulse          # Full-screen terminal display. Press q or Esc to exit.
suzu launch         # Opens the browser dashboard (virtual displays + live state).
```

To exercise work-in-progress bars, waiting-for-input states, and timed overlays locally, run any sample script in [examples/](examples/README.md).

## Install

These instructions describe **0.4.2**. Check `suzu --version` if a command is missing. To run this checkout directly, use `cargo run --locked -- serve` from the repository root.

### Native executable

Download the [release archive](https://github.com/sylin-org/suzu/releases) for your system. You can copy it to an offline computer and run the extracted executable directly. Put it on your `PATH` to use the shorter commands in this guide.

**Windows x86-64** · Extract `suzu-windows-x86_64.zip` and run this from the extracted folder in PowerShell.

```powershell
.\suzu.exe serve
```

**Linux** · Choose `x86_64`, `i686` (32-bit x86), or `aarch64` (ARM64). For example, on x86-64 run the following.

```sh
tar -xzf suzu-linux-x86_64.tar.gz
cd suzu-linux-x86_64
./suzu serve
```

### Package managers

Choose one installation method. Package managers need access to their package sources during installation. The [npm launcher](packaging/npm/README.md) uses Node.js to start the native executable.

| Method | Command |
| --- | --- |
| Cargo on Windows, Linux, macOS, or FreeBSD | `cargo install suzu` |
| Homebrew on Linux | `brew install sylin-org/tap/suzu` |
| npm on Windows or Linux | `npm install -g @sylin-org/suzu` |
| Run Pulse through npm | `npx @sylin-org/suzu pulse` |

### Optional system setup

Run `suzu install --dry-run` to inspect the plan, then `suzu install` to apply it. From an extracted archive, use `.\suzu.exe` or `./suzu` in place of `suzu`.

| System | What the native installer can configure |
| --- | --- |
| Windows | Per-user install, PATH, and Start menu shortcut, or a native Windows Service (`Suzu`) that starts at boot with `--service` (Administrator). |
| Linux | USB permissions, udev rules, SELinux labels where applicable, and a systemd, OpenRC, or runit service. Use the native installer for Void Linux with runit. |
| FreeBSD | `dialer` group membership and an rc.d service |
| macOS | A per-user LaunchAgent |

Use `--no-service` to skip background service setup or `suzu install --uninstall` to remove the native installation. The [Linux](packaging/linux/install.sh) and [Windows](packaging/windows/install.ps1) installer scripts are also available.

### Verified operating systems

We tested Suzu with USB displays and automatic firmware updates on these systems.

- Windows 11
- Alpine Linux, Bluefin (Fedora Atomic), CachyOS (Arch Linux), Debian, NixOS, Pop!_OS, Ubuntu, and Void Linux
- FreeBSD 15.2

## Monitor your computer

If a background service is already running, skip the first command. Otherwise, start Suzu in a terminal and leave it running.

```sh
suzu serve
```

Open [the local dashboard](http://127.0.0.1:7899/app/) or run `suzu launch` in another terminal. For a full-screen terminal view, run `suzu pulse`. To view another machine running Suzu through your own SSH connection, use `suzu pulse <ssh-host>`.

### Report a task

With the dashboard visible, run these commands one at a time. The same ID updates the same activity.

```sh
suzu progress backup 42% "Copying photos"
suzu progress backup wait "Connect the archive drive"
suzu progress backup 85% "Verifying files"
suzu progress backup done "Backup complete"
```

A waiting activity takes priority over running work. The originating tool handles the decision. Refresh long-running activities within 30 seconds or they expire. Use `fail` to report an error or `clear` to remove the activity quietly.

To wrap a command, try `suzu run tests -- cargo test` in a Rust project. Suzu reports the start and outcome and refreshes the activity every 10 seconds. The command still runs if the service is unavailable. Part of the command line appears on displays, so keep sensitive arguments out of it. See [exit status behavior](docs/compatibility.md) and [backup, build, and agent examples](examples/README.md).

### Show status badges

Badges show ongoing conditions at a glance until they are removed or expire. Suzu attaches no built-in meaning to any icon—your scripts decide what each symbol stands for.

```sh
suzu badge lock            # turn on the padlock badge (expires in 10 min)
suzu badge alert --ttl 60  # turn on the alert badge for 60 seconds
suzu badge                 # list active badges and remaining lifetimes
suzu badge lock off        # remove one badge
suzu badge clear           # remove all badges
```

Running `suzu badge <name>` again silently refreshes its lifetime without emitting an event or shuffling icon order. All badges live in RAM and clear on restart. Up to 8 badges can be active at once:

| Badge | Aliases | Example uses |
| --- | --- | --- |
| `lock` | `padlock` | VPN active, encrypted volume unlocked, restricted mode |
| `alert` | `exclamation`, `warn`, `warning` | Attention required, degraded state |
| `bell` | — | Pending notification or inbox item |
| `sync` | `reload`, `refresh` | Sync or replication active |
| `eye` | `watch` | Watching logs, recording, observation active |
| `bolt` | `zap`, `lightning` | High-power mode, charging, external power |
| `heart` | `health` | Service healthy, heartbeat present |
| `wrench` | `tool`, `tools` | Maintenance mode |

Each display adapts badges to its screen: **ESP8266 Slate** shows up to 3 `9×8` icons aligned with the hostname (and slides smoothly on overflow), **ESP32 T-Display** shows tinted `12×12` icons in the header (sliding on overflow), **RP2040 Matrix** glows and rotates them in the two upper corners, and **Pulse** and `/app/` list every active badge with its remaining lifetime.

### Choose what deserves attention

| What you want | Command |
| --- | --- |
| Show a short message | `suzu ok backup "Archive verified"` |
| Warn about a problem | `suzu warn storage "Low space"` |
| Show a status badge (expires in 10 min) | `suzu badge lock` or `suzu badge lock off` |
| Show a custom reading in the dashboard | `suzu set backup.age "12 minutes"` |
| Remove the reading | `suzu del backup.age` |
| Dim supported displays or resume normal brightness | `suzu quiet on` or `suzu quiet off` |
| Read current state or recent events | `suzu state` or `suzu log` |

An event appears for six seconds by default. A lower-severity event goes into the log without interrupting a more serious message. A hot CPU, memory, disk, or GPU reading is different. At 90% by default, supported displays highlight the value in place. It clears at 85% or below. [Configure thresholds, disk selection, and timing](docs/configuration.md).

## Use a USB display

The service discovers supported boards over USB. A terminal or browser works without a board.

| Board ID | Hardware | What you see |
| --- | --- | --- |
| `esp8266-oled` | ESP8266 with 128×64 SSD1306 OLED | **Slate** shows the hostname, XOR ribbon progress, aligned `9×8` badges, and three or four readings. The FLASH button rotates the view. |
| `esp32-tdisplay` | LilyGO T-Display ESP32 with 240×135 ST7789 TFT | **Aurora** shows cards, **Spark** adds history, and **Focus** emphasizes the busiest metric, all with header progress and tinted `12×12` badges. GPIO 0 rotates the view and GPIO 35 changes the face. |
| `rp2040-matrix` | Waveshare RP2040 5×5 WS2812 RGB matrix | **Lake** turns load into moving lights, shows progress on the bottom row, badges in the upper corners, and events as ripples. |

For full activity labels, percentages, and waiting status, use Pulse or the dashboard. The bundled ESP faces show one progress field and can show an ID or count instead of the label. The matrix has no text display.

1. Run `suzu boards` to see the catalog and `suzu list` to see what the running service detects. A **live** display is ready to use.
2. For a **candidate**, verify the board model and port. Run `suzu setup` for interactive setup or choose **Flash** in the dashboard. Flashing replaces the firmware on the selected board. A matching USB adapter alone does not identify the display.
3. Use **Identify** in the dashboard to locate a live unit. Adjust its brightness, rotation, or face. Suzu saves device preferences on the host, including supported button changes.

Confirmed Suzu boards can update automatically from a newer local firmware image. Start with `suzu serve --no-auto-update` to disable that behavior. **`suzu setup auto` can flash multiple matching candidates without another prompt.** Use `suzu setup --probe-only --port <PORT>` to inspect a target without writing firmware. Probing can reset the board.

If USB power remains after the host goes away, the display returns to an idle animation on shutdown or after 30 seconds of silence. It retains the hostname in RAM until power is lost.

## Command reference

Run `suzu --help` to list commands or `suzu <command> --help` for options. Client commands use `127.0.0.1:7899` unless you supply `--host`.

| Task | Commands |
| --- | --- |
| Run locally | `serve`, `launch`, `pulse` |
| Set up the host | `install`, `doctor` |
| Manage displays | `boards`, `list`, `setup`, `validate` |
| Report work | `progress`, `run` |
| Show status badges | `badge` (`lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`) |
| Send events | `info`, `ok`, `warn`, `error` |
| Change or inspect state | `set`, `del`, `quiet`, `state`, `log` |
| Connect a producer | `suzu -` reads lines from stdin. `suzu mcp` exposes `suzu_cmd` over stdio. |

See the [protocol reference](docs/protocol.md#5-producer-commands) for the command grammar, HTTP examples, and live event stream.

## Troubleshooting

| Symptom | First check |
| --- | --- |
| Connection refused | Run `suzu state`. Start `suzu serve` if needed. |
| Address already in use | Check whether the installer already started the service. Use the existing instance. |
| Dashboard unavailable but `suzu state` works | Check for `serve --no-ui`. Pulse and the API still work. |
| A board is missing or busy | Check the USB data cable, close other serial monitors, and run `suzu doctor` to inspect permissions and conflicts. |
| Preferences disappear after restart | Check the active [configuration path](docs/configuration.md) and whether the service user can write there. |

## Reference and development

- [Commands, HTTP, SSE, MCP, and serial protocol](docs/protocol.md) · [Compatibility and upgrades](docs/compatibility.md)
- [Add a display](docs/bring-your-own-device.md) · [Shared firmware core](firmware/suzu_core/README.md)
- [Build, test, and package Suzu](docs/building.md) · [Design principles](DESIGN.md) · [Roadmap](ROADMAP.md)
- [MIT license](LICENSE)
