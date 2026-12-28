# `suzu_core`: zero-allocation protocol and state engine

`suzu_core` is the standard C++17 engine shared by all native Suzu board firmwares (`esp8266-oled`, `esp32-tdisplay`, `rp2040-matrix`) and tested on desktop against the golden transcripts in `tests/transcripts/`.

## Design guarantees

- Zero heap allocation: `suzu_core.hpp` and `suzu_core.cpp` never use `new`, `malloc`, `std::string`, or `std::vector`. All tables and line buffers are fixed-size `char` arrays.
- Zero board or SDK dependencies: no Arduino, ESP, or Pico headers, so the same code compiles identically under a desktop C++17 compiler and PlatformIO toolchains.
- Three RAM-only states:
  - `State::UnnamedIdle`: fresh boot (`has_host_name() == false`); emits `hi` immediately on entering idle and every 2 s after.
  - `State::Monitor`: entered on any valid `snap`, `put`, `end`, `del`, `evt`, or `id` line (`bye` and `boot` do not enter Monitor).
  - `State::NamedIdle`: entered immediately on `bye` or after 30 s of host silence while `has_host_name() == true`; clears metrics, overlays, and identify state, keeps `host_name()` and resolved display settings in RAM, and emits `hi` immediately on transition and every 2 s after.
- Current boards advertise table and line limits, `counted=1` and `evtms=1`. The counted form uses `snap N`, N unique `row key value` lines and `end`. Invalid staging retains the previous table and rejects further rows until the boundary. A timed `evtms` replaces the fixed six-second timer with the host’s remaining milliseconds.
- Atomic `snap`..`put`..`end`: buffers incoming snapshot lines in staging and commits atomically on `end`. Staging is abandoned after 1 s, on `del`, `evt`, `bye`, or 30 s silence; a second `snap` clears staging and restarts the 1 s timer; `id` and `boot` leave staging intact.
- Severity-preempting overlays: `evt <level> <key> [text]` lasts 6 s (`Level::Info < Level::Ok < Level::Warn < Level::Error`, preempted only when expired or `new_level >= active_level`), and `id` lasts 3 s.

## Compile-time configuration and constants

Override buffer limits via compiler flags (for example `-DSUZU_MAX_LINE_BYTES=256` in `firmware/platformio.ini` for ESP32). All constants live in `namespace suzu`:

| Macro | Constant | Default | Compile-time bounds |
| --- | --- | --- | --- |
| `SUZU_MAX_LINE_BYTES` | `MAX_LINE_BYTES` | `128` | `64` to `256` |
| `SUZU_MAX_ENTRIES` | `MAX_ENTRIES` | `16` | `1` to `64` |
| `SUZU_MAX_KEY` | `MAX_KEY` | `32` | `8` to `64` |
| `SUZU_MAX_VAL` | `MAX_VAL` | `64` | `16` to `256` |

Timer constants (`inline constexpr uint32_t`): `SILENCE_TIMEOUT_MS = 30000`, `HI_INTERVAL_MS = 2000`, `SNAP_TIMEOUT_MS = 1000`, `OVERLAY_MS = 6000`, `IDENTIFY_MS = 3000`.

## Public C++17 API (`suzu_core.hpp`)

### Types

- `enum class State : uint8_t { UnnamedIdle = 0, Monitor = 1, NamedIdle = 2 };`
- `enum class Level : uint8_t { Info = 0, Ok = 1, Warn = 2, Error = 3 };`
- `struct Entry { char key[MAX_KEY + 1]; char val[MAX_VAL + 1]; };`
- `struct Overlay { bool active; Level level; char key[MAX_KEY + 1]; char text[MAX_VAL + 1]; uint32_t start_ms; };`
- `struct ProgressView { bool active; bool waiting; bool has_pct; uint8_t pct; char label[MAX_VAL + 1]; };`
- `enum class BadgeId : uint8_t { Lock = 0, Alert = 1, Bell = 2, Sync = 3, Eye = 4, Bolt = 5, Heart = 6, Wrench = 7 };`
- `struct BadgeList { uint8_t count; BadgeId ids[8]; };` (`BADGE_COUNT = 8`, `MAX_ACTIVE_BADGES = 8`)

### `suzu::Core` methods

| Signature | Behavior |
| --- | --- |
| `void reset(uint32_t now_ms = 0)` | Resets to `State::UnnamedIdle`, clears entries/hostname/overlay/identify/line buffer, sets `dirty` and pending `hi`. |
| `bool feed_byte(uint8_t b, uint32_t now_ms)` | Ignores `'\r'`; executes on `'\n'`; drops overflowed lines until next `'\n'`. Returns `true` when `'\n'` completes a valid verb. |
| `bool feed_line(const char* line, uint32_t now_ms)` | Feeds one NUL-terminated line (`nullptr` returns `false`; rejects `len >= MAX_LINE_BYTES`). |
| `bool tick(uint32_t now_ms)` | Advances snap (1 s), overlay (6 s), identify (3 s), silence (30 s), and `hi` (2 s) timers. Returns `true` when caller should transmit `hi`. |
| `State state() const` | Current RAM state (`UnnamedIdle`, `Monitor`, or `NamedIdle`). |
| `const char* host_name() const` | Never `nullptr`; returns `""` when unset. |
| `bool has_host_name() const` | `true` once `host.name` has been seen (preserved in `NamedIdle`). |
| `const char* get(const char* key) const` | Value for `key`, or `nullptr` if absent. |
| `size_t entry_count() const` / `const Entry* entry(size_t i) const` | Iterates stored key/value pairs (`entry()` returns `nullptr` if out of range). |
| `const Overlay& overlay() const` | Active timed event overlay (`overlay().active == false` when idle). |
| `bool identifying() const` | `true` during the 3 s `id` window. |
| `bool in_snap() const` | `true` while buffering a `snap`..`end` block. |
| `bool quiet() const` | Default `false`; `true` when `cfg.quiet` is `"1"`, `"true"`, or `"on"`. |
| `uint8_t brightness() const` | Default `128` if `cfg.brightness` is absent or invalid; clamps values above `255` to `255`. |
| `uint8_t rotation() const` | Default `0`; maps `0 -> 0`, `1` or `90 -> 1`, `2` or `180 -> 2`, `3` or `270 -> 3`, anything else `-> 0`. |
| `const char* face() const` | Never `nullptr`; returns `""` when `cfg.face` is absent. |
| `bool consume_dirty()` | Reads and clears the redraw flag (starts `true` after `reset()`). |
| `bool consume_boot_requested()` | Reads and clears the flag set by a parameterless `boot` line (for RP2040 UF2 updates). |

### Helpers

- `ProgressView read_progress(const Core& core)`: reads structured `progress.label`, `progress.id`, `progress.state` (`waiting` is `true` on exact `"waiting"` or `"WAIT"`), and `progress.pct` (rounded and clamped to `0` to `100`), with fallback to legacy `progress.<subkey>` entries (skipping `progress.count`).
- `BadgeList read_badges(const Core& core)`: parses `badge.active` CSV into up to 8 deduplicated `BadgeId` values in insertion order.
- `bool is_hot_metric(const char* hot_csv, const char* token)`: strips an optional leading `"sys."` from `token` and checks for a case-insensitive exact match in `hot_csv` (so both `"cpu"` and `"sys.cpu"` match `"cpu,disk"`).
- `bool hot_blink_hidden(uint32_t now_ms, bool quiet)`: returns `false` in quiet mode, otherwise `true` during the 250 ms off phase of a 900 ms cycle (650 ms on / 250 ms off).
- `size_t bounce_scroll_offset(size_t text_len, size_t view_chars, uint32_t now_ms, uint32_t step_ms, bool quiet)`: returns a deterministic ping-pong character offset (`0` when `quiet` or when `text_len <= view_chars`).

## Shared bitmaps and fonts (`suzu_badges.hpp`, `firmware/suzu_fonts/`)

`suzu_badges.hpp` is included automatically by `suzu_core.hpp`:

- Palettes: `BADGE_RGB888[8]` (`uint32_t`) and `BADGE_RGB565[8]` (`uint16_t`).
- OLED 9×8 monochrome: `BADGE_9X8[8][8]` (`uint16_t`, bit 8 = leftmost `x = 0`, bit 0 = rightmost `x = 8`) and `bool badge_9x8_px(BadgeId id, int x, int y)`.
- Matrix 5×5: `BADGE_5X5[8]` (`uint32_t`, bit 24 = top-left `(0, 0)`, bit 0 = bottom-right `(4, 4)`).
- TFT 12×12 4-bit alpha (enable with `-DSUZU_BADGES_TFT`): `BADGE_12X12_A4[8][72]` (6 bytes/row, high nibble = even `x`, low nibble = odd `x`) and `uint8_t badge_12x12_alpha(BadgeId id, int x, int y)` returning `0` to `255`.

`firmware/suzu_fonts/` provides MIT-licensed ProFont bitmaps (`PROFONT-LICENSE.txt`) for ASCII `32` to `126` (`PROGMEM` arrays):

- `profont12.hpp` (`suzu::fonts::pf12`): 6×12 (`uint8_t BITMAPS[95 * 12]`)
- `profont15.hpp` (`suzu::fonts::pf15`): 7×15 (`uint8_t BITMAPS[95 * 15]`)
- `profont22.hpp` (`suzu::fonts::pf22`): 12×22 (`uint16_t BITMAPS[95 * 22]`)

## Desktop verification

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

## Building board firmwares

Requires PlatformIO (`scripts/setup-dev.ps1 -WithFirmware` or `scripts/setup-dev.sh --with-firmware`):

```sh
python tools/build_firmware.py --board all
python tools/build_firmware.py --board esp8266-oled   # or rp2040-matrix, esp32-tdisplay
```

Built `.bin` and `.uf2` images land in `devices/<board-id>/` and are embedded into `suzu` automatically on the next Rust build.

[Wire protocol](../../docs/protocol.md) · [Bring your own device](../../docs/bring-your-own-device.md) · [Back to Suzu](../../README.md)
