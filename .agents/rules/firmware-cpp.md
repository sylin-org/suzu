---
trigger: glob
globs: "firmware/**/*"
description: "Native C++ PlatformIO firmware rules, radio-off policy, proven GPIO pinouts, and burn-in protection."
---

# Native C++ Firmware Rules

- **Zero heap allocation in `firmware/suzu_core/`:** Use fixed `char` buffers and flat tables so protocol parsing and state transitions can never fragment RAM or OOM on ESP8266. Keep `suzu_core/` free of Arduino/board headers so desktop native tests run the shared golden transcripts directly.
- **Disable unused radios on boot:** Explicitly disable WiFi (`WiFi.mode(WIFI_OFF); WiFi.forceSleepBegin();` on ESP8266; `WiFi.mode(WIFI_OFF); btStop();` on ESP32) in `setup()`.
- **Three RAM-only states (never write host data to flash):**
  1. **Unnamed Idle:** fresh power-on, ambient idle animation, no server name, emits `hi` every 2 s.
  2. **Monitor (+ Timed Overlay):** hostname + live metrics; `evt` overlays for ~6 s with severity preemption (`level >= active_level`).
  3. **Named Idle:** entered immediately on `bye` or after 30 s silence while USB stays powered — drops metrics/overlays, shows ambient idle **retaining `host.name` in RAM** until power loss/unplug.
- **Burn-in protection & readability:** Gently bounce-scroll hostnames that exceed display width, and apply subtle 1–2 px periodic pixel-orbit on OLEDs (paused in quiet mode).
- **Proven bench GPIO pinouts (do not guess):**
  - `esp8266-oled`: I2C `SDA=GPIO14`, `SCL=GPIO12`, probe `0x3C` then `0x3D`, SSD1306 128×64 (top 16 px yellow strip).
  - `esp32-tdisplay`: ST7789 135×240, SPI2 `SCK=18`, `MOSI=19`, `CS=5`, `DC=16`, `RST=23`, `BL=4`.
  - `rp2040-matrix`: 25× WS2812 on `GP16` (RGB order); `boot` line triggers `reset_usb_boot(0, 0)` into `RPI-RP2`.
