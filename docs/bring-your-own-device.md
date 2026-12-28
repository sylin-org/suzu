# Bring your own device into Suzu

If a board uses a serial protocol and flashing method Suzu already supports (`esp-slip` or `rp2040-uf2`), you can add it locally without touching Rust. Use [a custom serial device](#a-custom-serial-device) for a quick prototype or [a board pack](#a-board-pack) for a reusable firmware image. A new transport or flashing method needs host support.

If you are working with a coding agent, give it the exact board revision, schematic, and display controller. A starting prompt like this works well:

> Read `docs/bring-your-own-device.md`. Prepare a local board pack for my display and validate it offline. Tell me what you can verify without the board. Ask before stopping a service or flashing anything. After I verify the display, prepare the contribution.

## How Suzu discovers devices

Every supported board is a self-contained folder with a `board.toml` manifest and a prebuilt firmware binary:

```text
devices/
  <board-id>/
    board.toml          # USB VID:PID, silicon magic, flash params, capabilities, faces
    <board-id>.bin      # (or .uf2) built firmware binary
```

Suzu loads boards in two layers with the same folder layout:

1. Built-in (`devices/*/` in this repo): discovered at compile time by `crates/suzu/build.rs` and embedded directly in the `suzu` binary.
2. Local runtime overlay (no Rust recompile needed): loaded on top of built-ins at startup in ascending precedence order:
   - Linux/Unix system-wide (FHS `/usr/local/bin/suzu` installs): `/etc/suzu/devices/`
   - Next to the executable in `<exe_dir>/devices/` for portable installs (shared Unix binary directories such as `/usr/local/bin` are skipped)
   - Per-user directory at `$XDG_CONFIG_HOME/suzu/devices/` or `~/.config/suzu/devices/` on Unix, and `%APPDATA%\suzu\devices\` on Windows
   - `devices_dir` in `suzu.toml`, then `--devices-dir` on the command line (pass the same flag to `suzu boards` when inspecting it)

A matching `id` in an overlay overrides the built-in board; a new `id` adds a board at startup. Only load packs you trust, because a newer local image can trigger automatic updates on a confirmed ESP display. Run `suzu boards` to inspect the packs found by the CLI. For the packs loaded by the running service, check `boards` in [service info](http://127.0.0.1:7899/api/v1/info).

## A custom serial device

To hook up a quick Arduino, MicroPython, CircuitPython, or custom script to an already-running `suzu serve`:

1. Open serial at `115200` 8N1 and emit one `hi` line every 2 seconds while idle:
   ```text
   hi myboard-001 custom 0.1.0 hz=2 max=128 want=host.,sys.,progress.,badge.,cfg. faces=default
   ```
   When `board` is `custom` (or any ID not in the manifest), omitted capabilities default to `hz=2`, `max=128`, `want=host.,sys.,cfg.`, `faces=default`, `max_entries=16`, `max_key=32`, and `max_val=64`. `suzu serve` never auto-flashes a device reporting `board = custom`, even if its USB bridge shares a VID:PID with an official board.
2. Parse incoming UTF-8 lines (`snap`, `put <key> <val>`, `end`, `del <key>`, `evt <level> <key> [text]`, `id`, `bye`) per [`docs/protocol.md`](protocol.md) (which includes exact value formats and a complete serial transcript). Note that `suzu serve` keeps DTR and RTS low on open; on MicroPython/CircuitPython or TinyUSB boards that gate serial output on DTR, disable flow control or ignore DTR so `hi` lines still transmit.
3. USB discovery only opens ports whose VID:PID matches an entry in `suzu boards` (`1a86:7523`, `1a86:55d4`, `10c4:ea60`, `2e8a:*`, `239a:*` out of the box). If your board already uses one of those USB bridges, no `board.toml` is needed. If your board uses an unlisted VID:PID (such as an FTDI adapter or Arduino Uno), register a board pack in a local overlay directory (note that `board.toml` requires the full manifest schema below, including a `flash_method` and existing `firmware` file).

## A board pack

Follow these steps in order when onboarding a new board. From a repository checkout, run host commands with `cargo run --locked -- <command>` so you exercise your working tree rather than an older installed `suzu` binary.

### Step 1: Identify the hardware

1. Find the USB VID:PID and port without writing to the device:
   - Windows: `Get-PnpDevice -Class Ports -PresentOnly` or `cargo run --locked -- list`
   - Linux: `lsusb`, `ls -la /dev/ttyUSB* /dev/ttyACM*`, `cargo run --locked -- list`
2. Probe the board. This can reset an ESP board or enter its bootloader, without writing flash:
   ```sh
   cargo run --locked -- setup --probe-only --port <PORT>
   ```
   Record the exact `chip_magic` for an ESP (for example `0xfff0c101` for ESP8266, `0x00f01d83` for ESP32, `0x000007c6` for ESP32-S2), or check the `Board-ID` in `INFO_UF2.TXT` on an RP2040 bootloader volume.
3. Confirm the hardware details from the datasheet or PlatformIO board definition:
   - Display controller (SSD1306, SH1106, ST7789, ILI9341, WS2812, e-ink, and so on) and pixel resolution
   - Exact I²C (`SDA`, `SCL`, address) or SPI (`SCK`, `MOSI`, `CS`, `DC`, `RST`, backlight PWM pin) wiring
   - Flash layout and starting offset of the packaged image

### Step 2: Write `devices/<board-id>/board.toml`

Create `devices/<board-id>/board.toml` with a unique lowercase ID matching the parent directory name. The example below follows the [esp32-tdisplay manifest](../devices/esp32-tdisplay/board.toml) on the development branch. Use the fingerprint, flash layout, and firmware built for your exact board; never guess them from a shared USB serial adapter.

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
firmware_version = "0.1.10"
default_want = ["host.", "sys.", "progress.", "badge.", "cfg."]
default_hz = 10
default_max = 256
faces = ["aurora", "spark", "focus"]
```

For [RP2040 UF2 packs](../devices/rp2040-matrix/board.toml), set `flash_method = "rp2040-uf2"`, omit the ESP-specific fields, and set `uf2_board_id` to the expected `Board-ID` prefix from `INFO_UF2.TXT` (such as `RPI-RP2`).

#### `board.toml` field reference

| Field | Type | Required | Default / bounds | Notes |
| --- | --- | --- | --- | --- |
| `id` | string | Yes | `1` to `32` chars `[a-z0-9-]`, no edge `-` | Must match the parent folder name (`devices/<id>/`). |
| `name` | string | Yes | Non-empty | Human-readable display name. |
| `vid_pid` | string[] | Yes | Non-empty; `XXXX:YYYY` or `XXXX:*` | Hex USB VID:PIDs watched by discovery. Shared VID:PIDs (like `10c4:ea60`) are disambiguated by `chip_magic`; if two boards still share silicon magic, `suzu setup` prompts and `suzu setup auto` requires `--board`. |
| `flash_method` | string | Yes | `"esp-slip"` or `"rp2040-uf2"` | Only these two methods are supported. |
| `chip_magic` | string | If `esp-slip` | Hex `u32` (with or without `0x`) | Verified against ESP ROM `CHIP_DETECT_MAGIC_REG` (`0x40001000`) before erasing or writing. |
| `uf2_board_id` | string | If `rp2040-uf2` | Non-empty string | Exact or prefix match against `Board-ID:` in `INFO_UF2.TXT`. |
| `flash_offset` | string | No | `"0x0"` (hex `u32`) | Base write offset passed to `FLASH_BEGIN` (`0x0` on ESP8266; `0x1000` for merged ESP32 images). |
| `spi_attach` | bool | No | `false` | When `true`, sends ROM `SPI_ATTACH` and ramps baud rate to `460800` (set `true` on ESP32, `false` on ESP8266). |
| `erase_workaround` | bool | No | `false` | Enables the esptool ESP8266 ROM sector-erase size workaround (`true` on ESP8266, `false` on ESP32). |
| `post_reset_ms` | integer | No | `300` | Delay in ms after the post-flash hard reset pulse (`200` on ESP8266). |
| `firmware` | string | Yes | Existing file in `<board-dir>/` | Must pass the same image validation as the flasher (see below). |
| `firmware_version` | string | Yes | Strict `MAJOR.MINOR.PATCH` | Numeric semver used for `auto_update` comparisons and `--firmware-src` checks. |
| `default_want` | string[] | Yes | Non-empty prefix list | Include `"badge."` if the board renders status badges. |
| `default_hz` | integer | Yes | `1` to `60` | Default composer update rate in Hz. |
| `default_max` | integer | Yes | `64` to `256` | Maximum serial line length in bytes including `\n`; match `SUZU_MAX_LINE_BYTES`. |
| `default_max_entries` | integer | No | `16` (`1` to `64`) | Match `SUZU_MAX_ENTRIES`. |
| `default_max_key` | integer | No | `32` (`8` to `64`) | Match `SUZU_MAX_KEY`. |
| `default_max_val` | integer | No | `64` (`16` to `256`) | Match `SUZU_MAX_VAL`. |
| `faces` | string[] | Yes | Non-empty list | Advertised face IDs. |

### Step 3: Build native firmware with `suzu_core`

1. Add a pinned PlatformIO environment in `firmware/platformio.ini` (where `[platformio]` sets `src_dir = .`). Example based on `esp32-tdisplay`:
   ```ini
   [env:my-board]
   platform = espressif32@9.0.0
   board = ttgo-t1
   framework = arduino
   build_src_filter =
       +<my-board/src/*>
       +<suzu_core/suzu_core.cpp>
   build_flags =
       -std=gnu++17
       -I my-board/src
       -I suzu_core
       -I suzu_fonts
       -DSUZU_MAX_LINE_BYTES=256
       -DSUZU_BADGES_TFT
       -Wall
       -Wextra
   lib_deps =
       adafruit/Adafruit ST7735 and ST7789 Library@1.12.0
       adafruit/Adafruit GFX Library@2.0.1
       adafruit/Adafruit BusIO@1.17.4
   ```
2. Reuse `firmware/suzu_core/` (zero-allocation C++17 3-state machine; see [the `suzu_core` API reference](../firmware/suzu_core/README.md)) and `firmware/suzu_fonts/` (MIT ProFont bitmaps).
3. Register the board in `tools/build_firmware.py` (`BOARDS` tuple and `package_board()`). Note that ESP32 builds merge `bootloader.bin` (`0x1000`), `partitions.bin` (`0x8000`), `boot_app0.bin` (`0xE000`), and `firmware.bin` (`0x10000`) relative to `0x1000` into one ready-to-flash `.bin`. Run `python tools/build_firmware.py --board <board-id>` to stage the binary into `devices/<board-id>/`.
4. Keep embedded binaries lean (since every board in `devices/` is embedded in release executables) and verify WiFi/BT stayed stripped. For reference, the current bundled images are about 300 KB (`esp8266-oled.bin`), 428 KB (`esp32-tdisplay.bin`), and 115 KB (`rp2040-matrix.uf2`).

#### Hardware requirements

Every official board must follow these rules:

- Turn radios off. Disable and strip WiFi and Bluetooth: on ESP32, do not `#include <WiFi.h>` and call `btStop(); esp_bt_mem_release(ESP_BT_MODE_BTDM);` at boot; on ESP8266, call `WiFi.mode(WIFI_OFF); WiFi.forceSleepBegin();`.
- Stay RAM-only. Never write metrics, overlays, or hostnames to flash or EEPROM during normal operation.
- Flush the first `hi` cleanly. On ESP32, call `Serial.println();` right after `Serial.begin(115200);` so ROM boot garbage does not glue onto the first `hi` line.
- Handle TinyUSB / RP2040 CDC flow control. Call `Serial.ignoreFlowControl(true);` before `Serial.begin(115200);` so hosts that hold `DTR` low still receive `hi`. Handle `boot\n` (`core.consume_boot_requested()`) by calling `rp2040.rebootToBootloader()` for hands-free UF2 updates.
- Honor `cfg.*` and physical buttons. Support `cfg.rotation`, `cfg.brightness` (`0` turns the display/backlight/LEDs off; `cfg.quiet=1` caps brightness to 15% to 20% and pauses non-essential animations), and `id` (`core.identifying()`, 3 s visual identification). If the board has physical buttons, report user changes upstream with `cfg rotation <deg>`, `cfg face <name>`, or `cfg brightness <0..255>` (the host accepts those three upstream fields, not `cfg quiet`). To avoid a stale in-flight snapshot snapping a button change back, apply the change locally right away, record the press timestamp, and ignore incoming host changes to that setting for 600 ms while still updating your `last_host_*` tracker.
- Guard OLED and AMOLED panels against burn-in with subtle ±1 px pixel-orbit and smooth 1 px marquee scrolling with 5 s end-holds for long hostnames.
- Implement all 3 RAM states: fresh boot enters unnamed idle, and `bye` or 30 s of silence enters named idle while keeping `host.name` in RAM until power loss.

### Step 4: Validate the pack offline

Run these commands from the repository root, replacing `<board-id>` with your directory name:

```sh
cargo run --locked -- validate devices/<board-id> --firmware-src firmware
cargo run --locked -- boards --devices-dir devices
cargo test --locked --all-targets
```

`suzu validate` checks the `board.toml` schema, folder-name match, semver version, capability bounds, firmware structure and checksums, overlay loading, and (when `--firmware-src` is passed or `firmware/<board-id>/src/main.cpp` exists) verifies that `main.cpp` contains either the literal `"<board-id> <firmware_version>"` or both `"\"<board-id>\""` and `"\"<firmware_version>\""`.

#### Inspect the simulated wire transcript

Run `suzu validate <board-dir> --simulate` on one pack or pass the parent directory to check several. From a checkout you can include the firmware version check in the same run.

```sh
cargo run --locked --bin suzu -- validate devices --firmware-src firmware --simulate
```

ESP checks cover the chip family, flash offset, segment boundaries, checksums and any appended image digest. The bundled T-Display layout requires a merged bootloader, partition table and application. The OLED layout requires the ESP8266 bootloader and application with the eboot size and CRC fields. For RP2040 use 512-byte UF2 blocks with distinct, aligned 256-byte flash pages and either no family flag or the RP2040 family ID.

For each valid pack the simulator starts with a synthetic device `hi` and prints the host’s `snap` through `end`, followed by changes as a backup pauses for approval. Look for the warning, `id` and `bye`. The greeting can omit optional fields to fit a small line. Omitted capabilities come from the pack.

- Compare `entries` and `updated_entries` with the board’s table size. `dropped_oversubscribed_keys` counts eligible keys displaced from the initial snapshot by higher-priority entries. Prefix filtering and overlong keys are excluded from this count.
- Check that the selected keys match `default_want` and that critical readings survive. A Matrix pack can omit `host.name`. Values are truncated at a UTF-8 boundary to fit both the value and line budgets.
- Compare `longest_line_bytes` with `max_line`. The count includes the final newline. A framing or capability violation fails validation.

The simulator uses the live composer and wire encoder in memory. It never opens a serial port. Physical wiring, timing on the device, firmware behavior and visual layout still require the bench test below.

### Step 5: Test the pack on the intended device

Run `cargo run --locked -- boards` to find your overlay directories, copy the `<board-id>/` folder into one of them (so the overlay directory contains `<board-id>/board.toml` and its firmware binary), and start or restart Suzu. Confirmed ESP displays update by default. Check the running version before starting a manual transfer.

```sh
cargo run --locked -- doctor                  # confirms daemon, PATH, permissions, and overlay dirs
cargo run --locked -- boards                  # confirms <board-id> shows as overlay
cargo run --locked -- list                    # confirms board detected as candidate
```

Verify the board model, wiring, and target port before first-time setup.

1. For a board that needs provisioning, run `cargo run --locked -- setup --port <PORT>`. Setup delegates to the running service unless you pass an explicit `--firmware-dir` or `--devices-dir`; without a daemon, it opens the device directly.
2. Confirm `list` shows the device as `live` with the expected `<chip-id>` and version.
3. Verify live metrics (`sys.cpu`, `sys.mem`, `sys.disk`, and `sys.gpu` if present) and hot-number blinking (`>= 90%`).
4. Verify work in progress (`progress build 42% "Compiling"`, `progress build wait "Approve?"`, `progress build done "OK"`).
5. Verify status badges (`badge lock`, `badge alert`, `badge clear`).
6. Verify a timed overlay (`warn test "Hello from Suzu"` appears for 6 s, then returns cleanly) and identify (`POST /api/v1/devices/<chip-id>/id` or Identify in `/app/`).
7. During a Suzu restart, verify that a powered display keeping `host.name` enters `NamedIdle`.
8. Iterate visually with the user until the face looks right.

## Firmware example

This skeleton shows the serial loop using the `suzu_core` helpers. Replace the sample identity with a stable chip ID, the board ID, and the firmware version, then add display setup, drawing, and any board-specific bootloader handling.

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
        Serial.println("hi myboard-001 my-board 0.1.0 want=host.,sys.,progress.,badge.,cfg. faces=default");
    }
    if (g_core.consume_dirty()) {
        const suzu::ProgressView prog = suzu::read_progress(g_core);
        const suzu::BadgeList badges = suzu::read_badges(g_core);
        const bool cpu_hot = suzu::is_hot_metric(g_core.get("sys.hot"), "sys.cpu");
        // Render g_core.state() (UnnamedIdle / Monitor / NamedIdle),
        // g_core.identifying(), g_core.overlay(), g_core.host_name(),
        // g_core.get("sys.cpu"), cpu_hot, prog, and badges.
        (void)prog; (void)badges; (void)cpu_hot;
    }
    delay(5);
}
```

### Compatibility and capability budgets

- `suzu_core` defaults to `SUZU_MAX_ENTRIES = 16`, `SUZU_MAX_KEY = 32`, `SUZU_MAX_VAL = 64`, and `SUZU_MAX_LINE_BYTES = 128` (pass `-DSUZU_MAX_LINE_BYTES=256` in `platformio.ini` for ESP32). The host composer applies those exact limits to every outgoing snapshot and delta, reserving slots in priority order: `cfg.*`, `host.name`, `sys.{cpu,mem,disk,gpu,hot}`, `progress.*` and `badge.active`, and then optional keys.
- For hot threshold blinking (`sys.hot`), call `suzu::is_hot_metric(core.get("sys.hot"), "sys.cpu")` (accepts either `"cpu"` or `"sys.cpu"`) and `suzu::hot_blink_hidden(now_ms, core.quiet())` (650 ms on / 250 ms off, suppressed in quiet mode). Skip `"sys.hot"` if your face iterates generic `sys.*` keys.
- For work in progress and badges, call `suzu::read_progress(core)` and `suzu::read_badges(core)` rather than scanning `progress.*` manually. Test running, waiting, expiry, and badge overflow with multiple active items.

## Contribution checklist

Separate offline/simulated checks from physical hardware checks in your PR description:

Build and simulated checks (no serial access):

- [ ] `cargo run --locked -- validate devices/<board-id> --firmware-src firmware` exits `0`
- [ ] `suzu validate devices/<board-id> --simulate` passes and the transcript includes the keys the display needs
- [ ] `suzu_core` desktop transcript suite passes ([Linux/macOS GCC/Clang or Windows MSVC commands](../firmware/suzu_core/README.md#desktop-verification))
- [ ] `pio run -d firmware -e <board-id>` compiles cleanly with pinned versions in `firmware/platformio.ini`
- [ ] `cargo run --locked -- boards --devices-dir <temp-dir>` (containing `<board-id>/board.toml` and firmware) loads the folder as a runtime overlay without recompiling Rust
- [ ] `cargo test --locked --all-targets` passes with the new folder embedded from `devices/<board-id>/`

**Physical checks for a new board**

- [ ] `cargo run --locked -- setup --probe-only --port <PORT>` matches `chip_magic` / `uf2_board_id`
- [ ] `cargo run --locked -- setup --port <PORT>` flashes cleanly and the device attaches as `live` in `list`
- [ ] Verified live telemetry, hot-number blink (`>= 90%`), work in progress (`running` / `wait` / `done`), status badges (`badge lock`), 6 s timed overlay (`warn test hi`), 3 s identify, `quiet on`, and `NamedIdle` when `suzu serve` stops

After physical testing, include the board pack and its build inputs in the PR:

- `devices/<board-id>/board.toml` + `devices/<board-id>/<firmware>`
- `firmware/<board-id>/src/*` + `firmware/platformio.ini` + `tools/build_firmware.py`
- Entries in the [README USB display table](../README.md#use-a-usb-display), [hardware guide](hardware.md), and [CI firmware matrix](../.github/workflows/ci.yml)

## Pack admission and replay

Both overlay loading and pack validation check metadata and the declared firmware bytes. Supply the image alongside its manifest. ESP images must be at least 4096 bytes and pass the family and layout checks. The writer repeats image validation before erase. Use an exact numeric version triple for a pack. The live greeting decoder also accepts older decorated version strings. A rejected override quarantines its identified board and blocks the embedded fallback for that selection. A later valid overlay can restore that ID. Keep each nested board in its own ID-named folder. Flat manifests can carry multiple board records. Embedded images are selected by board ID and filename together. Keep official images directly in the pack folder with a `.bin` or `.uf2` extension.

Validation with `--simulate` emits legacy and negotiated transcripts per pack. To replay them, run `python tests/replay_simulation.py target/debug/suzu ./test_suzu_core` with the built host and desktop C++ test executable. The harness checks counted replacement, incomplete snapshots, deltas, events and return to idle without serial discovery.
