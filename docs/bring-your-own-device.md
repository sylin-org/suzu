# Bring Your Own Device into Suzu

Suzu is built so that **adding a new USB display requires zero Rust code changes** — and an AI coding agent can investigate your board, build native firmware, activate it locally right away, and prepare a clean Pull Request for you.

## Quick Start for Users (Hand This to Your Agent)

Plug your display into USB, open Suzu in your coding agent, and say:

> Read `docs/bring-your-own-device.md`. I have a `<board name>` plugged into `<COM port or /dev/tty...>`. Investigate its hardware, build a Suzu firmware and `devices/<board-id>/` pack for it, install it into my local Suzu overlay folder so I can test it live, and once I approve how it looks, prepare a Pull Request.

That's it. You should only need to confirm before flashing and tell the agent how the display looks on your desk.

---

## How Suzu Discovers Devices

Every supported board is a self-contained folder containing a `board.toml` manifest and its prebuilt firmware binary:

```text
devices/
  <board-id>/
    board.toml          # USB VID:PID, silicon magic, flash params, capabilities, faces
    <board-id>.bin      # (or .uf2) built firmware binary
```

Suzu loads boards in **two layers using the exact same folder layout**:

1. **Built-in (`devices/*/` in this repo):** Auto-discovered at compile time by `crates/suzu/build.rs` and embedded directly into the `suzu` binary.
2. **Local runtime overlay (no Rust recompile required):** Loaded on top of built-ins at startup in ascending precedence order:
   - Linux/Unix system-wide (FHS `/usr/local/bin/suzu` installs): `/etc/suzu/devices/`
   - **Beside the binary** (Windows `%LOCALAPPDATA%\Programs\Suzu\devices\`, portable `/opt/suzu/devices/`, or dev folders — cleanly deleted when you remove the Suzu directory; skipped when the binary sits in a shared Unix system bin dir like `/usr/local/bin`): `<exe_dir>/devices/`
   - Per-user fallback (when `<exe_dir>` is read-only): `~/.config/suzu/devices/` on Linux/macOS, `%APPDATA%\suzu\devices\` on Windows
   - Explicit override: `--devices-dir <DIR>` (on `suzu serve`, `suzu setup`, `suzu boards`) or `devices_dir = "..."` in `suzu.toml`

A matching `id` in an overlay overrides the built-in board; a new `id` adds a brand-new board immediately. Run `suzu boards` at any time to inspect all built-in + overlaid boards and your active overlay directories.

---

## Path A — Instant DIY / Custom Script Device (Zero Host Files)

If you just want a quick Arduino, MicroPython, CircuitPython, or custom script talking to an already-running `suzu serve`:

1. Open serial at `115200` 8N1 and emit one `hi` line every 2 seconds while idle:
   ```text
   hi myboard-001 custom 0.1.0 hz=2 max=128 want=host.,sys.,cfg. faces=default
   ```
2. Parse incoming UTF-8 lines (`snap`, `put <key> <val>`, `end`, `del <key>`, `evt <level> <key> [text]`, `id`, `bye`) per [`docs/protocol.md`](protocol.md).
3. If your board's USB bridge uses a VID:PID not already listed in `suzu boards`, add a minimal `devices/<id>/board.toml` to your local overlay folder so `suzu serve` watches its port.

---

## Path B — Agent & Contributor Playbook (First-Class Board Pack)

Follow these steps in order when onboarding a new board for a user.

### Step 1 — Hardware Recon & Safety (Do Not Guess)

1. **Identify USB VID:PID and port** without writing to the port:
   - Windows: `Get-PnpDevice -Class Ports -PresentOnly` or `suzu list`
   - Linux: `lsusb`, `ls -la /dev/ttyUSB* /dev/ttyACM*`, `suzu list`
2. **Probe silicon identity read-only** (never erases flash):
   ```sh
   suzu setup --probe-only --port <PORT>
   ```
   Record the exact `chip_magic` (ESP8266/ESP32 family) or `uf2_board_id` (RP2040/UF2 family).
3. **Verify exact hardware specs** from the board's datasheet or PlatformIO board definition:
   - Display controller (SSD1306, SH1106, ST7789, ILI9341, WS2812, e-ink, etc.) and pixel resolution
   - Exact I²C (`SDA`, `SCL`, address) or SPI (`SCK`, `MOSI`, `CS`, `DC`, `RST`, backlight PWM pin) wiring
   - Flash layout (`flash_offset` — e.g. `0x0` for ESP8266, `0x1000` for ESP32 merged images, `0x0` for ESP32-S3 merged images)

### Step 2 — Write `devices/<board-id>/board.toml`

Create `devices/<board-id>/board.toml` (pick a clear lowercase kebab-case `id`, e.g. `esp32s3-amoled`):

```toml
id = "esp32s3-amoled"
name = "Waveshare ESP32-S3 AMOLED"
vid_pid = ["303a:1001"]          # hex VID:PID, or "2e8a:*" wildcard
flash_method = "esp-slip"        # "esp-slip" or "rp2040-uf2"
chip_magic = "0x000007c6"        # required for esp-slip (exact value from --probe-only)
flash_offset = "0x0"             # "0x0" (ESP8266 / ESP32-S3) or "0x1000" (ESP32)
spi_attach = true                # true on ESP32 family; false on ESP8266
erase_workaround = false         # true on ESP8266 ROM erase bug; false on ESP32
post_reset_ms = 300
firmware = "esp32s3-amoled.bin"
firmware_version = "0.1.0"
default_want = ["host.", "sys.", "progress.", "cfg."]
default_hz = 10                  # match display refresh comfort (2 Hz OLED, 10 Hz TFT/LED)
default_max = 256                # line buffer budget matching SUZU_MAX_LINE_BYTES
faces = ["default"]
```

For UF2 boards (`flash_method = "rp2040-uf2"`), omit `chip_magic`/`flash_offset`/`spi_attach` and set `uf2_board_id = "RPI-RP2"` (exact `Board-ID` line from `INFO_UF2.TXT`).

### Step 3 — Build Native Firmware Reusing `suzu_core`

1. Add a PlatformIO environment in `firmware/platformio.ini` that compiles `+<board-id>/src/*` + `+<suzu_core/suzu_core.cpp>`.
2. Reuse `firmware/suzu_core/` (zero-allocation C++17 3-state machine: `UnnamedIdle` → `Monitor` (+ 6 s overlay) → `NamedIdle`) and `firmware/suzu_fonts/` (MIT ProFont bitmaps).
3. Wire packaging in `tools/build_firmware.py` so `python3 tools/build_firmware.py --board <board-id>` outputs the ready-to-flash `.bin`/`.uf2` directly into `devices/<board-id>/`.

#### Mandatory Hardware Hygiene Checklist

Every official board must respect these rules (learned empirically across real hardware):

- **Radios off:** Disable and strip WiFi/Bluetooth. On ESP32, **do not `#include <WiFi.h>`** and call `btStop(); esp_bt_mem_release(ESP_BT_MODE_BTDM);` at boot. On ESP8266, call `WiFi.mode(WIFI_OFF); WiFi.forceSleepBegin();`.
- **RAM-only operation:** Never write metrics, overlays, or hostnames to flash/EEPROM during normal operation.
- **Clean first `hi`:** On ESP32, emit `Serial.println();` right after `Serial.begin(115200);` so ROM boot garbage never glues onto the first `hi` line.
- **TinyUSB / RP2040 CDC flow control:** Call `Serial.ignoreFlowControl(true);` before `Serial.begin(115200);` so hosts that keep `DTR` low still receive `hi`. Handle `boot\n` (`core.consume_boot_requested()`) by calling `rp2040.rebootToBootloader()` for hands-free UF2 updates.
- **Respect `cfg.*` & physical buttons:** Honor `cfg.rotation`, `cfg.brightness` (`0` = display off, `cfg.quiet=1` caps brightness to ~20% and pauses non-essential animations), and `id` (3 s visual identification). If the board has physical buttons, report user changes upstream via `cfg rotation <deg>` / `cfg face <name>` (with a brief ~600 ms echo-settle guard) so `suzu serve` syncs `/app/` and persists choices to `suzu.toml` while the board stays RAM-only.
- **Burn-in protection (OLED/AMOLED):** Include subtle ±1 px pixel-orbit and smooth 1 px marquee scrolling with 5 s end-holds for long hostnames.
- **3 RAM states:** Fresh boot shows unnamed idle; `bye` or 30 s silence enters named idle (keeping `host.name` in RAM until power loss).

### Step 4 — Install Locally for Immediate Live Testing (Zero Rust Recompile)

Copy `devices/<board-id>/` directly into the user's local Suzu overlay folder (`suzu boards` prints the exact paths for their OS — `<exe_dir>/devices/<board-id>/` on Windows/portable installs, or `~/.config/suzu/devices/<board-id>/` on Linux FHS installs), restart `suzu serve` (with user approval), and verify:

```sh
suzu doctor                                   # confirms daemon, PATH, permissions, and overlay dirs
suzu boards                                   # confirms <board-id> shows as overlay
suzu list                                     # confirms board detected as candidate
```

Ask the user for explicit approval before flashing, then flash and bench-test:

1. Flash via `suzu setup --port <PORT>` (automatically delegates through a running `suzu serve` via `POST /api/v1/devices/<PORT>/flash` without needing to stop the daemon, or uses direct serial when offline).
2. Confirm `suzu list` shows the device `live` with the expected `<chip-id>` and version.
3. Verify live metrics (`sys.cpu`, `sys.mem`, `sys.disk`, and `sys.gpu` if present).
4. Verify timed overlay: `suzu warn test "Hello from Suzu"` (appears ~6 s, returns cleanly).
5. Verify identify: `POST /api/v1/devices/<chip-id>/id` (or **Identify** in `/app/`).
6. Verify `NamedIdle`: stop `suzu serve` and confirm the display enters idle while keeping the hostname.
7. Iterate visually with the user until they are happy with the face.

### Step 5 — Validate Offline & Prepare the Pull Request

Before touching hardware or opening a PR, run the offline validation suite:

```sh
suzu validate devices/<board-id> --firmware-src firmware   # manifest, binary header, overlay load, hi version agreement
cargo test --all-targets                                   # verifies devices/<board-id>/ auto-embeds cleanly
```

#### Minimal Complete Firmware Skeleton

Every new C++17 firmware only needs `suzu_core` plus a render callback:

```cpp
#include <Arduino.h>
#include "suzu_core.hpp"

static suzu::Core g_core;

void setup() {
    Serial.begin(115200);
    Serial.println();            // flush ROM boot noise
    g_core.reset(millis());
}

void loop() {
    const uint32_t now = millis();
    while (Serial.available() > 0) {
        g_core.feed_byte(static_cast<uint8_t>(Serial.read()), now);
    }
    if (g_core.tick(now)) {
        Serial.println("hi myboard-001 my-board 0.1.0 faces=default");
    }
    if (g_core.consume_dirty()) {
        // Render g_core.state() (UnnamedIdle / Monitor / NamedIdle),
        // g_core.host_name(), g_core.get("sys.cpu"), g_core.get("sys.hot"),
        // g_core.get("progress.label"), and g_core.overlay().
    }
    delay(5);
}
```

#### Compatibility & Capability Budgets

- **`suzu_core` defaults:** `MAX_ENTRIES = 16`, `MAX_KEY = 32`, `MAX_VAL = 64`, `MAX_LINE_BYTES = 128` (or `256` on ESP32). Suzu's host composer budgets every outgoing snapshot and delta identically to these limits and preserves `cfg.*` → `host.name` → `sys.{cpu,mem,disk,gpu,hot}` → `progress.*` → optional keys in priority order.
- **Hot threshold blinking (`sys.hot`):** Use `suzu::is_hot_metric(core.get("sys.hot"), "sys.cpu")` and `suzu::hot_blink_hidden(now_ms, core.quiet())` (650 ms on / 250 ms off, suppressed in quiet mode). Remember to skip `"sys.hot"` if your face iterates generic `sys.*` keys.
- **Work in progress (`progress.*`):** The winning ephemeral activity projects onto `progress.id`, `progress.state`, `progress.label`, optional `progress.pct`, and `progress.count` — older firmwares that simply read `progress.*` continue working without protocol changes.

#### Verification Checklist (Simulated vs. Physical Bench)

Distinguish offline/simulated checks from physical hardware checks in your PR description:

- **Simulated / offline checks (required in CI, zero serial ports touched):**
  - [ ] `suzu validate devices/<board-id> --firmware-src firmware` exits `0`
  - [ ] `g++ -std=c++17 -Wall -Wextra -Werror firmware/suzu_core/suzu_core.cpp firmware/suzu_core/test_suzu_core.cpp && ./a.out` passes all transcripts
  - [ ] `pio run -d firmware -e <board-id>` compiles cleanly with pinned versions in `firmware/platformio.ini`
  - [ ] `suzu boards --devices-dir <temp-dir>` loads the folder as a runtime overlay without recompiling Rust
  - [ ] `cargo test --all-targets` passes with the new folder embedded from `devices/<board-id>/`
- **Physical bench checks (explicit user approval required before flashing):**
  - [ ] `suzu setup --probe-only --port <PORT>` matches `chip_magic` / `uf2_board_id`
  - [ ] `suzu setup --port <PORT>` flashes cleanly and device attaches as `live` in `suzu list`
  - [ ] Verified live telemetry, hot-number blink (`>= 90%`), 6 s timed overlay (`suzu warn test hi`), 3 s identify, `quiet on`, and `NamedIdle` on `suzu serve` stop

Once approved on the bench, keep the PR strictly scoped to:
- `devices/<board-id>/board.toml` + `devices/<board-id>/<firmware>`
- `firmware/<board-id>/src/*` + `firmware/platformio.ini` + `tools/build_firmware.py`
- Optional 1-row addition to the **Supported Displays** table in `README.md`
