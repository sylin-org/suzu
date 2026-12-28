#pragma once

#include <cstddef>
#include <cstdint>

#include "suzu_badges.hpp"

namespace suzu {

#ifndef SUZU_MAX_LINE_BYTES
#define SUZU_MAX_LINE_BYTES 128
#endif
#ifndef SUZU_MAX_ENTRIES
#define SUZU_MAX_ENTRIES 16
#endif
#ifndef SUZU_MAX_KEY
#define SUZU_MAX_KEY 32
#endif
#ifndef SUZU_MAX_VAL
#define SUZU_MAX_VAL 64
#endif

// Advertise the exact table compiled into this board, including overrides.
#define SUZU_STR_INNER(n) #n
#define SUZU_STR(n) SUZU_STR_INNER(n)
#define SUZU_WIRE_CAPS " counted=1 evtms=1 entries=" SUZU_STR(SUZU_MAX_ENTRIES) \
    " key=" SUZU_STR(SUZU_MAX_KEY) " val=" SUZU_STR(SUZU_MAX_VAL) \
    " max=" SUZU_STR(SUZU_MAX_LINE_BYTES)

inline constexpr size_t MAX_LINE_BYTES = SUZU_MAX_LINE_BYTES;
inline constexpr size_t MAX_ENTRIES = SUZU_MAX_ENTRIES;
inline constexpr size_t MAX_KEY = SUZU_MAX_KEY;
inline constexpr size_t MAX_VAL = SUZU_MAX_VAL;

static_assert(MAX_LINE_BYTES >= 64 && MAX_LINE_BYTES <= 256,
              "SUZU_MAX_LINE_BYTES must be in [64, 256]");
static_assert(MAX_ENTRIES >= 1 && MAX_ENTRIES <= 64,
              "SUZU_MAX_ENTRIES must be in [1, 64]");
static_assert(MAX_KEY >= 8 && MAX_KEY <= 64,
              "SUZU_MAX_KEY must be in [8, 64]");
static_assert(MAX_VAL >= 16 && MAX_VAL <= 256,
              "SUZU_MAX_VAL must be in [16, 256]");

inline constexpr uint32_t SILENCE_TIMEOUT_MS = 30000;
inline constexpr uint32_t HI_INTERVAL_MS = 2000;
inline constexpr uint32_t SNAP_TIMEOUT_MS = 1000;
inline constexpr uint32_t OVERLAY_MS = 6000;
inline constexpr uint32_t IDENTIFY_MS = 3000;

enum class State : uint8_t {
    UnnamedIdle = 0,
    Monitor = 1,
    NamedIdle = 2,
};

enum class Level : uint8_t {
    Info = 0,
    Ok = 1,
    Warn = 2,
    Error = 3,
};

struct Entry {
    char key[MAX_KEY + 1];
    char val[MAX_VAL + 1];
};

struct Overlay {
    bool active = false;
    Level level = Level::Info;
    char key[MAX_KEY + 1] = {};
    char text[MAX_VAL + 1] = {};
    uint32_t start_ms = 0;
};

struct ProgressView {
    bool active = false;
    bool waiting = false;
    bool has_pct = false;
    uint8_t pct = 0;
    char label[MAX_VAL + 1] = {};
};

/// Deterministic ping-pong scroll offset for long hostnames.
/// Returns 0 when text fits in view_chars or when quiet mode is active.
size_t bounce_scroll_offset(size_t text_len,
                            size_t view_chars,
                            uint32_t now_ms,
                            uint32_t step_ms,
                            bool quiet);

/// Check whether `token` (e.g. "cpu" or "sys.cpu") appears in a comma-separated
/// `sys.hot` value (e.g. "cpu,disk"). Case-insensitive exact token match.
bool is_hot_metric(const char* hot_csv, const char* token);

/// Calm 900 ms blink cycle (650 ms visible / 250 ms hidden) for hot metric numbers.
/// Always returns false (steady visible) when quiet mode is active.
bool hot_blink_hidden(uint32_t now_ms, bool quiet);

class Core;

/// Extract structured `progress.*` activity (or legacy `progress.<name> <val>`).
ProgressView read_progress(const Core& core);

/// Extract active badges from `badge.active` CSV in stable display order.
BadgeList read_badges(const Core& core);

/// Pure zero-allocation RAM-only protocol & state engine shared by board firmwares.
class Core {
public:
    Core();

    /// Reset all state to UnnamedIdle at the given timestamp.
    void reset(uint32_t now_ms = 0);

    /// Ingest a single serial byte. Ignores '\r', executes on '\n', and drops
    /// lines exceeding MAX_LINE_BYTES cleanly until the next '\n'.
    /// Returns true when '\n' completes a recognized valid command line.
    bool feed_byte(uint8_t b, uint32_t now_ms);

    /// Ingest a complete NUL-terminated line (with or without trailing \r/\n).
    /// Returns true when the line is a recognized, well-formed command.
    bool feed_line(const char* line, uint32_t now_ms);

    /// Advance protocol timers (overlay 6s, identify 3s, snap 1s, silence 30s, hi 2s).
    /// Sets internal dirty flag on visible state transitions.
    /// Returns true when the caller should emit a `hi` beacon.
    bool tick(uint32_t now_ms);

    State state() const { return state_; }
    const char* host_name() const { return host_name_; }
    bool has_host_name() const { return has_host_name_; }

    /// Look up a live metric value by key, or nullptr if absent.
    const char* get(const char* key) const;
    size_t entry_count() const { return entries_.count; }
    const Entry* entry(size_t index) const;

    const Overlay& overlay() const { return overlay_; }
    bool identifying() const { return identifying_; }
    bool in_snap() const { return in_snap_; }

    // Convenience getters for cfg.* keys
    bool quiet() const;
    uint8_t brightness() const;
    uint8_t rotation() const;
    const char* face() const;

    /// Read and clear the dirty flag indicating visible state changed.
    bool consume_dirty();

    /// Read and clear the RP2040 bootloader reboot request flag (`boot` verb).
    bool consume_boot_requested();

private:
    struct Table {
        Entry items[MAX_ENTRIES];
        size_t count;
    };

    bool parse_line(const char* line, size_t len, uint32_t now_ms);
    bool discard_rows_ = false;
    bool counted_ = false;
    uint32_t expected_ = 0;
    uint32_t overlay_ms_ = OVERLAY_MS;
    bool process_line(const char* line, size_t len, uint32_t now_ms);
    void enter_monitor(uint32_t now_ms);
    void enter_idle(uint32_t now_ms);
    void abandon_snap();

    static bool upsert(Table& table,
                       const char* key,
                       size_t key_len,
                       const char* val,
                       size_t val_len);
    static bool remove_key(Table& table, const char* key);
    static const char* find_key(const Table& table, const char* key);
    static bool tables_equal(const Table& a, const Table& b);
    static size_t utf8_clamp_len(const char* s, size_t len, size_t max_bytes);

    State state_ = State::UnnamedIdle;
    Table entries_ = {};
    Table staging_ = {};
    bool in_snap_ = false;
    uint32_t snap_start_ms_ = 0;

    bool has_host_name_ = false;
    char host_name_[MAX_VAL + 1] = {};

    Overlay overlay_ = {};
    bool identifying_ = false;
    uint32_t identify_start_ms_ = 0;

    uint32_t last_host_ms_ = 0;
    uint32_t last_hi_ms_ = 0;
    bool hi_pending_ = true;

    bool dirty_ = true;
    bool boot_requested_ = false;

    char line_buf_[MAX_LINE_BYTES + 1] = {};
    size_t line_len_ = 0;
    bool line_overflow_ = false;
};

} // namespace suzu
