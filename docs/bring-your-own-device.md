# Bring Your Own Device into Suzu

For a board using an existing serial protocol and flashing method, you can add a local display without changing Rust. Choose [a custom serial device](#a-custom-serial-device) for a quick prototype or [a board pack](#a-board-pack) for a reusable firmware image. A new transport or flashing method needs host support.

If you work with a coding agent, provide the exact board revision, schematic, and display controller. A useful starting request is below.

> Read `docs/bring-your-own-device.md`. Prepare a local board pack for my display and validate it offline. Tell me what you can verify without the board. Ask before stopping a service or flashing anything. After I verify the display, prepare the contribution.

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
   - Beside the executable in `<exe_dir>/devices/` for portable installs. Shared Unix binary directories are skipped.
   - Per-user directory under `$XDG_CONFIG_HOME/suzu/devices/` or `~/.config/suzu/devices/` on Unix and `%APPDATA%\suzu\devices\` on Windows.
   - `devices_dir` in the service configuration, then `--devices-dir` when supplied. Pass the same explicit directory to `suzu boards` when inspecting it.

A matching `id` in an overlay overrides the built-in board. A new `id` adds a board at startup. Only load trusted packs. A newer local image can trigger automatic updates of a confirmed device. Use `--no-auto-update` when testing a pack. Run `suzu boards` at any time to inspect all built-in + overlaid boards and your active overlay directories.

---

## A custom serial device

If you just want a quick Arduino, MicroPython, CircuitPython, or custom script talking to an already-running `suzu serve`:

1. Open serial at `115200` 8N1 and emit one `hi` line every 2 seconds while idle:
   ```text
   hi myboard-001 custom 0.1.0 hz=2 max=128 want=host.,sys.,progress.,cfg. faces=default
   ```
2. Parse incoming UTF-8 lines (`snap`, `put <key> <val>`, `end`, `del <key>`, `evt <level> <key> [text]`, `id`, `bye`) per [`docs/protocol.md`](protocol.md).
3. If your board's USB bridge uses a VID:PID not already listed in `suzu boards`, add a minimal `devices/<id>/board.toml` to your local overlay folder so `suzu serve` watches its port.

---

## A board pack

Follow these steps in order when onboarding a new board for a user.

### Step 1 — Identify the hardware

1. **Identify USB VID:PID and port** without writing to the port:
   - Windows: `Get-PnpDevice -Class Ports -PresentOnly` or `suzu list`
   - Linux: `lsusb`, `ls -la /dev/ttyUSB* /dev/ttyACM*`, `suzu list`
2. **Probe the selected board.** This can reset the board or enter its bootloader. It does not write a firmware image.
   ```sh
   suzu setup --probe-only --port <PORT>
   ```
   Record the exact `chip_magic` for an ESP. For an RP2040, verify the `Board-ID` in the bootloader volume’s `INFO_UF2.TXT`.
3. **Verify exact hardware specs** from the board's datasheet or PlatformIO board definition:
   - Display controller (SSD1306, SH1106, ST7789, ILI9341, WS2812, e-ink, etc.) and pixel resolution
   - Exact I²C (`SDA`, `SCL`, address) or SPI (`SCK`, `MOSI`, `CS`, `DC`, `RST`, backlight PWM pin) wiring
   - Flash layout and the starting offset of the packaged image

### Step 2 — Write `devices/<board-id>/board.toml`

Create `devices/<board-id>/board.toml` with a unique lowercase ID. This [bundled T-Display manifest](../devices/esp32-tdisplay/board.toml) shows the format. Use the fingerprint, flash layout, and firmware built for your exact board. Never infer them from a shared USB adapter.

```toml
id = "esp32-tdisplay"
name = "LilyGO T-Display ESP32"
vid_pid = ["1a86:55d4", "10c4:ea60"]
flash_method = "esp-slip"
chip_magic = "0x00f01d83"
flash_offset = "0x1000"
spi_attach = true
erase_workaround = false
post_reset_ms = 300
firmware = "esp32-tdisplay.bin"
firmware_version = "0.1.5"
default_want = ["host.", "sys.", "progress.", "cfg."]
default_hz = 10
default_max = 256
faces = ["aurora", "spark", "focus"]
```

Optional `default_max_entries`, `default_max_key`, and `default_max_val` default to 16 entries, 32 key bytes, and 64 value bytes. Keep them consistent with the firmware buffers. `default_max` is the maximum wire line length in bytes, including the newline.

For [RP2040 UF2 packs](../devices/rp2040-matrix/board.toml), use `flash_method = "rp2040-uf2"` and omit ESP-specific fields. Set `uf2_board_id` to the expected `Board-ID` prefix from `INFO_UF2.TXT`, such as `RPI-RP2`.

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

### Step 4 — Validate the pack offline

Run these checks from the repository root after replacing `<board-id>` with the directory name. Look for the source version check in the validator output. A missing source file skips that check.

```sh
suzu validate devices/<board-id> --firmware-src firmware
suzu boards --devices-dir devices
cargo test --locked --all-targets
```

### Step 5 — Test the pack on the intended device

Run `suzu boards` to locate the overlay directories. Copy the board folder into one of them and start the service with `--no-auto-update` for manual testing. Obtain approval before restarting a running service.

```sh
suzu doctor                                   # confirms daemon, PATH, permissions, and overlay dirs
suzu boards                                   # confirms <board-id> shows as overlay
suzu list                                     # confirms board detected as candidate
```

Verify the board model, wiring and target port with the user. Obtain explicit approval before flashing.

1. Run `suzu setup --port <PORT>`. Setup can delegate to the running service when no explicit firmware or devices directory is supplied. Without a daemon, it uses direct device access.
2. Confirm `suzu list` shows the device `live` with the expected `<chip-id>` and version.
3. Verify live metrics (`sys.cpu`, `sys.mem`, `sys.disk`, and `sys.gpu` if present).
4. Verify timed overlay: `suzu warn test "Hello from Suzu"` (appears ~6 s, returns cleanly).
5. Verify identify: `POST /api/v1/devices/<chip-id>/id` (or **Identify** in `/app/`).
6. With explicit approval to stop the service, verify that a powered display retaining `host.name` enters `NamedIdle`.
7. Iterate visually with the user until they are happy with the face.

## Firmware example

This skeleton illustrates the serial loop. Replace the sample identity with a stable chip ID, the board ID and the firmware version. Supply display initialization, rendering, and any board-specific bootloader handling.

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

### Compatibility and capability budgets

- **`suzu_core` defaults:** `MAX_ENTRIES = 16`, `MAX_KEY = 32`, `MAX_VAL = 64`, `MAX_LINE_BYTES = 128` (or `256` on ESP32). Suzu's host composer budgets every outgoing snapshot and delta identically to these limits and preserves `cfg.*` → `host.name` → `sys.{cpu,mem,disk,gpu,hot}` → `progress.*` → optional keys in priority order.
- **Hot threshold blinking (`sys.hot`):** Use `suzu::is_hot_metric(core.get("sys.hot"), "sys.cpu")` and `suzu::hot_blink_hidden(now_ms, core.quiet())` (650 ms on / 250 ms off, suppressed in quiet mode). Remember to skip `"sys.hot"` if your face iterates generic `sys.*` keys.
- **Work in progress.** Read `progress.label` and `progress.state` by name. Render `progress.pct` only when present. `progress.count` describes concurrency. The first matching `progress.*` key can be an ID or count. Test running, waiting, and expiry with more than one activity.

## Contribution checklist

Distinguish offline/simulated checks from physical hardware checks in your PR description:

- **Build and simulated checks without serial access**
  - [ ] `suzu validate devices/<board-id> --firmware-src firmware` exits `0`
  - [ ] `g++ -std=c++17 -Wall -Wextra -Werror firmware/suzu_core/suzu_core.cpp firmware/suzu_core/test_suzu_core.cpp && ./a.out` passes all transcripts
  - [ ] `pio run -d firmware -e <board-id>` compiles cleanly with pinned versions in `firmware/platformio.ini`
  - [ ] `suzu boards --devices-dir <temp-dir>` loads the folder as a runtime overlay without recompiling Rust
  - [ ] `cargo test --all-targets` passes with the new folder embedded from `devices/<board-id>/`
- **Physical checks with approval before flashing or stopping a service**
  - [ ] `suzu setup --probe-only --port <PORT>` matches `chip_magic` / `uf2_board_id`
  - [ ] `suzu setup --port <PORT>` flashes cleanly and device attaches as `live` in `suzu list`
  - [ ] Verified live telemetry, hot-number blink (`>= 90%`), 6 s timed overlay (`suzu warn test hi`), 3 s identify, `quiet on`, and `NamedIdle` on `suzu serve` stop

After physical testing, include the board pack and its build inputs in the PR.

- `devices/<board-id>/board.toml` + `devices/<board-id>/<firmware>`
- `firmware/<board-id>/src/*` + `firmware/platformio.ini` + `tools/build_firmware.py`
- A row in the [USB display table](../README.md#use-a-usb-display) and the board environment in the [CI firmware matrix](../.github/workflows/ci.yml)
