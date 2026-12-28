# USB displays: buying, flashing, and troubleshooting

Start `suzu serve` and run `suzu launch` in another terminal to open the [dashboard](http://127.0.0.1:7899/app/). It previews Slate on the OLED and Aurora, Spark, and Focus on the TFT. Lake runs on the physical 5×5 Matrix.

Suzu includes the flasher and all three firmware images. Save any project or files you need before flashing. You can install Arduino, MicroPython or CircuitPython again later, but Suzu cannot restore the previous contents. You can connect multiple displays to the same host.

## Supported boards and buying guide

Run `suzu boards` to see available firmware versions and any local overlays. The [firmware table](compatibility.md#release-and-development-builds) compares the 0.5.0 release with the development branch.

### `esp8266-oled` (ESP8266 128×64 OLED)

- What to buy: NodeMCU-style ESP8266 board (`nodemcuv2` compatible, CH340 `1a86:7523` or CP2102 `10c4:ea60` USB bridge) with an onboard 0.96" 128×64 SSD1306 OLED wired on I2C `SDA = GPIO 14` (D5) and `SCL = GPIO 12` (D6). Dual-color yellow/blue SSD1306 panels align with the Slate header and body layout. The firmware probes I2C address `0x3C` first and falls back to `0x3D`.
- What not to buy: 1.3" SH1106 displays, or ESP8266 OLED boards wired on `GPIO 4` / `GPIO 5` (D2/D1) instead of `GPIO 14` / `GPIO 12`, unless you plan to build a custom board pack in [bring-your-own-device.md](bring-your-own-device.md).
- Face and buttons: `slate` shows the hostname, progress bar, up to 3 badges (sliding on overflow), and 3 or 4 readings. The onboard `FLASH` (`PRG`, GPIO 0) button cycles all four orientations (`0`, `90`, `180`, `270`).
- Brightness and burn-in: default contrast is 70% (`178/255`), quiet mode caps contrast at 20% (`51/255`) and pauses animations, and brightness `0` powers the OLED panel off. Monitor rows shift by ±1 px every 60 seconds to reduce burn-in.

### `esp32-tdisplay` (LilyGO T-Display ESP32)

- What to buy: the original LilyGO T-Display ESP32 with classic ESP32 silicon (`0x00f01d83`), a 1.14" 240×135 ST7789 IPS TFT, and a CH9102 (`1a86:55d4`) or CP2104 (`10c4:ea60`) USB bridge.
- What not to buy: LilyGO T-Display-S3 (320×170), T-Display-S2, or T-Display RP2040. They use different chips, pinouts, and screen resolutions and will not match `esp32-tdisplay`.
- Faces and buttons: `aurora` (metric cards), `spark` (48-sample 1 Hz rolling sparklines), and `focus` (busiest metric highlighted with companion pills). All three adapt to landscape (`0`/`180`) and portrait (`90`/`270`). The right/bottom button (GPIO 0) cycles rotation (`0`, `90`, `180`, `270`); the left/top button (GPIO 35) cycles faces (`aurora`, `spark`, `focus`).
- Brightness: default backlight duty is 75% (`191/255`), quiet mode caps it at 20% (`51/255`) and pauses animations, and brightness `0` turns the backlight completely off.

### `rp2040-matrix` (Waveshare RP2040-Matrix)

- What to buy: Waveshare RP2040-Matrix with a 5×5 WS2812 RGB LED grid on GPIO 16 (`2e8a:*` or `239a:*` USB VID:PID, `RPI-RP2` UF2 bootloader).
- Face and buttons: `lake` maps system load to moving color fields, shows progress on the bottom row, badges in the upper corners (rotating on overflow), and events as ripples. Supports all four rotations (`0`, `90`, `180`, `270`). The board has no user buttons (only hardware BOOT and RESET for bootloader entry).
- Brightness: default is 30% (`76/255`) so the LEDs stay comfortable on a desk, quiet mode caps brightness at 15% (`38/255`) with static anchor LEDs, and brightness `0` turns all 25 LEDs off.

## First-time flashing

Plug in your display with a USB data cable and check what the running service sees:

```sh
suzu boards
suzu list
```

In this `suzu list` example from a development build, the T-Display on `COM5` is live. Suzu is still waiting for a handshake on `COM8`.

```text
esp32-d4e5f6       esp32-tdisplay   serial  0.1.10   COM5
COM5               1a86:55d4        live    esp32-d4e5f6 (esp32-tdisplay)
COM8               10c4:ea60        candidate awaiting hi handshake
```

Port statuses in `suzu list` and `/api/v1/devices`:

- `live`: confirmed Suzu device receiving telemetry.
- `candidate`: matching USB serial adapter not currently speaking the Suzu protocol.
- `busy`: port could not be opened (in use by another program or missing permissions).
- `updating`: firmware flash in progress.
- `ignored`: port listed in `ignored_ports` in `suzu.toml`.

### Flashing an ESP8266 or ESP32

Run `suzu setup` interactively (or click Flash in `/app/`). If `suzu serve` is already running, `suzu setup` delegates flashing through the daemon automatically so you do not need to stop the service. Before erasing or writing flash, Suzu checks the ESP ROM chip magic (`0xfff0c101` for ESP8266, `0x00f01d83` for ESP32) and aborts on any mismatch. Even with silicon verification, a shared USB bridge like CP2102 (`10c4:ea60`) cannot verify which screen is wired to the chip, so confirm your board model before proceeding.

To inspect a port without writing flash, run:

```sh
suzu setup --probe-only --port <PORT>
```

Probing enters the ESP ROM bootloader and resets the board back to normal boot. Unplug unrelated boards before using `suzu setup auto`. It can flash unambiguous ESP candidates or a single mounted BOOTSEL drive without prompting. To reboot a Matrix over serial, select its port explicitly with `--port <PORT>`.

### Flashing an RP2040 for the first time

A brand-new Waveshare RP2040-Matrix does not speak Suzu's serial protocol yet, so enter its USB bootloader manually once:

1. Hold the BOOT button on the board while plugging in the USB cable, then release BOOT.
2. Confirm an `RPI-RP2` mass-storage drive mounts on your computer.
3. Run `suzu setup --port <DRIVE>` with the actual drive or mount path, for example `suzu setup --port E:` or `suzu setup --port /mnt/rp2`. A bootloader volume appears in the OS file manager, outside the dashboard’s serial port list. Select it explicitly when a serial board is also connected. Suzu checks `INFO_UF2.TXT` for `Board-ID: RPI-RP2` and copies `rp2040-matrix.uf2`. The board reboots and attaches as `live` when discovery is enabled.

For a powered Matrix, start an update manually. The service checks the image before asking a live board to reboot into BOOTSEL. Serial updates require the OS to mount the new drive where the service can see it. Disconnect other bootloader devices before starting. Existing drives are excluded. A change in mounted volumes during direct setup confirmation stops the reboot. Suzu requires the same single new matching drive on two consecutive scans. Interactive direct setup asks you to confirm that drive before copying. On a headless host, prefer manual BOOTSEL and an explicit mount path. The service skips unattended Matrix reboots because a shared Board-ID cannot establish which unit mounted.

## Automatic updates and manual updates

By default (`auto_update = true`), when a confirmed `live` ESP display sends a valid `hi` with a matching board ID and a strictly older numeric firmware version than the active manifest, `suzu serve` updates it automatically. Candidate ports and custom boards (`board = custom`) are never auto-updated.

For a manual update through the daemon, the dashboard and interactive setup show the eligible board names and image hash prefixes before confirmation. A shared USB bridge can match more than one board. The daemon checks the target token and full image and board digests again after queuing. If a device reconnects or its pack changes, review a fresh plan. Duplicate live chip IDs block flashing on both ports until the ambiguity is resolved.

During an update, the port transitions to `updating`, other displays remain live, and each `(chip_id, target_version)` is attempted at most once per daemon run to prevent flash loops. A queued update stops if its original session changes. ESP updates also compare the six hexadecimal digits in the live ID with the ROM factory MAC suffix. Those digits are a consistency check and can collide. Use explicit offline setup for custom identification formats.

Closing a browser tab or losing the CLI connection after handoff leaves the service in charge of the write. Check `suzu list`, `suzu list --json` or Displays before attempting another update. The service keeps the last 32 results in memory. A transfer can be `failed`, `transferred` or `uncertain` (for example a disconnect during the final UF2 write). Only a fresh matching chip, board and version within 30 seconds changes a result to `confirmed`. A transfer alone provides no readback guarantee. An offline setup cannot confirm a running version.

If the drive never appears, look for a BOOTSEL volume and mount it manually or unplug and reconnect the Matrix to resume the installed firmware. If an ESP transfer stops after erase, retry setup with the correct port and board. The writer retries an explicit negative acknowledgement only. A missing acknowledgement leaves the block outcome uncertain.

To disable automatic updates, set `auto_update = false` in `suzu.toml` or start with `suzu serve --no-auto-update`. When disabled, you can update manually at any time via:

- CLI: `suzu setup --port <PORT>`
- Dashboard: open `/app/`, go to Displays, and click Update / Re-flash
- HTTP: `POST /api/v1/devices/<chip-id-or-port>/flash`

## Customizing displays and persistence

Settings follow a simple persistence rule:

- Persisted to `suzu.toml` `[keys]` AND applied in RAM: changes made in `/app/`, via `POST /api/v1/devices/{id}/config`, or with physical buttons on the board.
- Session-only in RAM (cleared on daemon restart): `suzu quiet on|off` and `suzu set ...` commands.

The dashboard and HTTP `brightness` field use percentages (`0` to `100`), while `suzu.toml` `[keys]`, `cfg.brightness`, and HTTP `brightness_raw` use the firmware's `0` to `255` scale (`50%` maps to `128`). See [configuration](configuration.md#expiry-and-preferences) for editing `[keys]` directly.

## USB drivers and troubleshooting

### Cables and power

- Use a USB data cable; charge-only cables power the board without exposing a serial port.
- Many inexpensive ESP8266 and LilyGO boards lack the 5.1 kΩ USB-C CC resistors required by USB-C hosts. If a board does not enumerate over a USB-C to USB-C cable, switch to a USB-A to USB-C cable (or a USB-A hub).

### Windows

- Check Device Manager under Ports (COM & LPT) for `COMx` entries.
- If a board appears as an unrecognized USB Serial device, install the matching vendor driver: WCH CH340/CH9102 (`1a86:7523`, `1a86:55d4`) or Silicon Labs CP210x (`10c4:ea60`).
- Close Arduino IDE, PlatformIO serial monitor, PuTTY, or other tools holding the COM port.

### Linux

- Run `suzu doctor` to check serial group membership, udev rules, and conflicting daemons (`ModemManager`, `brltty`, `garden-firefly`) without touching serial ports.
- If you did not run `suzu install`, add your user to `dialout` (Debian/Ubuntu/Fedora) or `uucp` (Arch/Void) and log out and back in.
- On Debian/Ubuntu, `brltty` frequently claims CH340 (`1a86:7523`) devices and disconnects `/dev/ttyUSB0` immediately after plug-in. Remove or mask `brltty` if you do not use a Braille display.
- `60-suzu.rules` sets `ENV{ID_MM_DEVICE_IGNORE}="1"` to keep `ModemManager` off supported adapters.
- To exclude an unrelated serial device (such as a Zigbee dongle or UPS), add its exact kernel port path (for example `/dev/ttyUSB0`) to `ignored_ports` in `suzu.toml` (symlinks under `/dev/serial/by-id/...` are not resolved).

### FreeBSD

- USB serial ports appear as `/dev/cuaU*`. Ensure the service user is in the `dialer` group (handled automatically by `suzu install`).
- For a first-time RP2040 flash, mount the `RPI-RP2` FAT volume (for example under `/mnt/rp2`) if your desktop does not automount it, then run `suzu setup --port /mnt/rp2`.

### macOS

- Serial devices appear as `/dev/cu.*` and require no extra group membership, though CH340 or CP210x boards may need a matching driver depending on macOS version.
- macOS builds from source (`cargo install suzu`) and is not yet part of the verified USB hardware matrix.

### Recovery and blank screens

- Board fails to enter flash mode or flash was interrupted: unplug and replug while holding the board's BOOT or FLASH button (and tap RESET if present), then run `suzu setup --port <PORT>` again.
- Board shows `live` in `suzu list` but the screen is dark: check that brightness is not set to `0` in `/app/` or `suzu.toml` (and check quiet mode). On `esp8266-oled`, a `live` board with a dark screen usually means the OLED is wired to different I2C pins than `GPIO 14` / `GPIO 12` or uses an SH1106 controller instead of SSD1306.
- Board shows an idle animation instead of metrics: confirm `suzu serve` is running and the board is listed as `live`; displays return to Named Idle after 30 seconds without host frames.

[Back to Suzu](../README.md) · [Configuration](configuration.md) · [Bring your own device](bring-your-own-device.md) · [Operations and security](operations.md)
