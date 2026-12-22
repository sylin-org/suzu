# `suzu_core` — Zero-Allocation Protocol & State Engine

`suzu_core` is the pure standard C++17 engine shared by all native Suzu board firmwares (`esp8266-oled`, `esp32-tdisplay`, `rp2040-matrix`) and verified on desktop against the golden transcripts in `tests/transcripts/`.

## Design Guarantees

- **Zero heap allocation:** No `new`, `malloc`, `std::string`, or `std::vector` in `suzu_core.hpp` / `suzu_core.cpp`. All tables and line buffers use fixed-size `char` arrays (`SUZU_MAX_LINE_BYTES=128`, `SUZU_MAX_ENTRIES=16`, `SUZU_MAX_KEY=32`, `SUZU_MAX_VAL=64`; compile-time ranges are 64–256 line bytes, 1–64 entries, 8–64 key bytes, and 16–256 value bytes).
- **Zero board/SDK dependencies:** No Arduino, ESP, or Pico headers. Compiles identically with a desktop C++17 compiler and PlatformIO toolchains.
- **3-state RAM-only machine:**
  - `State::UnnamedIdle` — fresh boot (`has_host_name == false`), emits `hi` every 2 s (and immediately on entering idle).
  - `State::Monitor` — entered on any valid host line (`snap`, `put`, `end`, `del`, `evt`, `id`).
  - `State::NamedIdle` — entered immediately on `bye` or after 30 s host silence while `has_host_name == true`; clears metrics/overlays, retains `host_name` in RAM, and emits `hi` every 2 s.
- **Atomic `snap`..`put`..`end`:** Buffers incoming snapshot lines in staging (abandoned after 1 s or on `del`/`evt`/`bye`) and swaps atomically on `end`.
- **Severity-preempting overlays:** `evt <level> <key> [text]` stays active for 6 s (`Info < Ok < Warn < Error`; preempted only when expired or `new_level >= active_level`). `id` stays active for 3 s.
- **Burn-in helpers:** `bounce_scroll_offset()` computes a deterministic ping-pong scroll offset (suppressed when `quiet == true` or text fits).

## Rendering activity, badges, and thresholds

- **Activity:** Read `progress.label`, `progress.state`, and optional `progress.pct` via `suzu::read_progress(core)`. A waiting activity can replace a running one. `progress.count` is the number of live activities, so treating the first `progress.*` value as a percentage can show the wrong number.
- **Status badges:** Call `suzu::read_badges(core)` to decode `badge.active` into an ordered, deduplicated `BadgeList` of up to 8 `BadgeId` values (`Lock`, `Alert`, `Bell`, `Sync`, `Eye`, `Bolt`, `Heart`, `Wrench`). Shared native bitmaps live in `suzu_badges.hpp`: `badge_9x8_px()` (monochrome OLED aligned to ProFont 12), `badge_12x12_alpha()` (4-bit alpha TFT icons enabled with `-DSUZU_BADGES_TFT`), `BADGE_5X5` (5×5 matrix bitmaps), and `BADGE_RGB565` / `BADGE_RGB888` palettes.
- **Thresholds:** Use `sys.hot` (`suzu::is_hot_metric()`) to identify affected readings and `suzu::hot_blink_hidden(now_ms, core.quiet())` to time their blink. See the [wire protocol](../../docs/protocol.md) for details.

## Desktop Verification

From the repository root:

```sh
# Linux / macOS (GCC/Clang)
g++ -std=c++17 -Wall -Wextra -Werror -pedantic \
    firmware/suzu_core/suzu_core.cpp \
    firmware/suzu_core/test_suzu_core.cpp \
    -o test_suzu_core
./test_suzu_core
```

```powershell
# Windows (MSVC Developer Command Prompt)
cl /nologo /utf-8 /std:c++17 /EHsc /W4 /WX firmware\suzu_core\suzu_core.cpp firmware\suzu_core\test_suzu_core.cpp /Fe:test_suzu_core.exe
.\test_suzu_core.exe
```

## Building Board Firmwares

Requires PlatformIO (`scripts/setup-dev.ps1 -WithFirmware` or `scripts/setup-dev.sh --with-firmware`):

```sh
python3 tools/build_firmware.py --board all
python3 tools/build_firmware.py --board esp8266-oled   # or rp2040-matrix, esp32-tdisplay
```

Built `.bin`/`.uf2` images are staged into `devices/<board-id>/` and auto-embedded into `suzu` on the next Rust build.
