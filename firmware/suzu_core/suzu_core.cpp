#include "suzu_core.hpp"

#include <cstring>

namespace suzu {

namespace {

bool parse_uint(const char* s, uint32_t& out) {
    if (s == nullptr || s[0] == '\0') {
        return false;
    }
    uint32_t val = 0;
    for (size_t i = 0; s[i] != '\0'; ++i) {
        const char c = s[i];
        if (c < '0' || c > '9') {
            return false;
        }
        const uint32_t digit = static_cast<uint32_t>(c - '0');
        if (val > 1000000u) {
            val = 1000000u;
        } else {
            val = val * 10u + digit;
        }
    }
    out = val;
    return true;
}

bool parse_level(const char* s, size_t len, Level& out) {
    if (len == 4 && std::memcmp(s, "info", 4) == 0) {
        out = Level::Info;
        return true;
    }
    if (len == 2 && std::memcmp(s, "ok", 2) == 0) {
        out = Level::Ok;
        return true;
    }
    if (len == 4 && std::memcmp(s, "warn", 4) == 0) {
        out = Level::Warn;
        return true;
    }
    if (len == 5 && std::memcmp(s, "error", 5) == 0) {
        out = Level::Error;
        return true;
    }
    return false;
}

bool verb_eq(const char* verb, size_t verb_len, const char* literal) {
    const size_t lit_len = std::strlen(literal);
    return verb_len == lit_len && std::memcmp(verb, literal, lit_len) == 0;
}

} // namespace

size_t bounce_scroll_offset(size_t text_len,
                            size_t view_chars,
                            uint32_t now_ms,
                            uint32_t step_ms,
                            bool quiet) {
    if (quiet || view_chars == 0 || step_ms == 0 || text_len <= view_chars) {
        return 0;
    }
    const size_t max_offset = text_len - view_chars;
    const size_t period = 2u * max_offset;
    const uint32_t step = now_ms / step_ms;
    const size_t phase = static_cast<size_t>(step % static_cast<uint32_t>(period));
    return (phase <= max_offset) ? phase : (period - phase);
}

Core::Core() {
    reset(0);
}

void Core::reset(uint32_t now_ms) {
    state_ = State::UnnamedIdle;
    entries_ = Table{};
    staging_ = Table{};
    in_snap_ = false;
    discard_rows_ = counted_ = false;
    snap_start_ms_ = 0;

    has_host_name_ = false;
    std::memset(host_name_, 0, sizeof(host_name_));

    overlay_ = Overlay{};
    identifying_ = false;
    identify_start_ms_ = 0;

    last_host_ms_ = now_ms;
    last_hi_ms_ = now_ms;
    hi_pending_ = true;

    dirty_ = true;
    boot_requested_ = false;

    std::memset(line_buf_, 0, sizeof(line_buf_));
    line_len_ = 0;
    line_overflow_ = false;
}

bool Core::feed_byte(uint8_t b, uint32_t now_ms) {
    if (b == '\r') {
        return false;
    }
    if (b == '\n') {
        if (line_overflow_) {
            if (in_snap_) discard_rows_ = true;
            line_overflow_ = false;
            line_len_ = 0;
            return false;
        }
        line_buf_[line_len_] = '\0';
        const size_t len = line_len_;
        line_len_ = 0;
        return process_line(line_buf_, len, now_ms);
    }
    if (line_overflow_) {
        return false;
    }
    if (b == '\0' || line_len_ >= MAX_LINE_BYTES) {
        line_overflow_ = true;
        line_len_ = 0;
        return false;
    }
    line_buf_[line_len_++] = static_cast<char>(b);
    return false;
}

bool Core::feed_line(const char* line, uint32_t now_ms) {
    if (line == nullptr) {
        return false;
    }
    char buf[MAX_LINE_BYTES + 1];
    size_t len = 0;
    for (size_t i = 0; line[i] != '\0'; ++i) {
        const char c = line[i];
        if (c == '\r') {
            continue;
        }
        if (c == '\n') {
            break;
        }
        if (len >= MAX_LINE_BYTES) {
            if (in_snap_) discard_rows_ = true;
            return false;
        }
        buf[len++] = c;
    }
    buf[len] = '\0';
    return process_line(buf, len, now_ms);
}

bool Core::process_line(const char* line, size_t len, uint32_t now_ms) {
    if (in_snap_ && static_cast<uint32_t>(now_ms - snap_start_ms_) >= SNAP_TIMEOUT_MS) {
        abandon_snap();
        discard_rows_ = true;
    }
    const bool ok = parse_line(line, len, now_ms);
    if (!ok && in_snap_) discard_rows_ = true;
    return ok;
}

bool Core::parse_line(const char* line, size_t len, uint32_t now_ms) {
    if (len == 0) {
        return false;
    }

    size_t verb_len = 0;
    while (verb_len < len && line[verb_len] != ' ') {
        ++verb_len;
    }
    if (verb_len == 0) {
        return false;
    }

    if (verb_eq(line, verb_len, "snap")) {
        const bool counted = verb_len != len;
        uint32_t expected = 0;
        if (counted && (!parse_uint(line + verb_len + 1, expected) || expected > MAX_ENTRIES)) {
            return false;
        }
        abandon_snap();
        counted_ = counted;
        expected_ = expected;
        enter_monitor(now_ms);
        in_snap_ = true;
        snap_start_ms_ = now_ms;
        return true;
    }

    if (verb_len == len) {
        if (verb_eq(line, verb_len, "end")) {
            if (discard_rows_ || (in_snap_ && counted_ && staging_.count != expected_)) {
                abandon_snap();
                return false;
            }
            const State prev_state = state_;
            enter_monitor(now_ms);
            if (in_snap_) {
                if (!tables_equal(entries_, staging_)) {
                    entries_ = staging_;
                    dirty_ = true;
                }
                abandon_snap();
                const char* hn = find_key(entries_, "host.name");
                if (hn != nullptr && hn[0] != '\0') {
                    if (!has_host_name_ || std::strcmp(host_name_, hn) != 0) {
                        const size_t hn_len = std::strlen(hn);
                        std::memcpy(host_name_, hn, hn_len + 1);
                        has_host_name_ = true;
                        dirty_ = true;
                    }
                }
            } else if (prev_state != State::Monitor) {
                dirty_ = true;
            }
            return true;
        }
        if (verb_eq(line, verb_len, "id")) {
            enter_monitor(now_ms);
            identifying_ = true;
            identify_start_ms_ = now_ms;
            dirty_ = true;
            return true;
        }
        if (verb_eq(line, verb_len, "bye")) {
            abandon_snap();
            enter_idle(now_ms);
            return true;
        }
        if (verb_eq(line, verb_len, "boot")) {
            boot_requested_ = true;
            return true;
        }
        return false;
    }

    // Verbs with arguments (line[verb_len] == ' ')
    size_t arg_start = verb_len + 1;
    const bool row = verb_eq(line, verb_len, "row");
    if (row || verb_eq(line, verb_len, "put")) {
        // Counted rows are never interpreted as deltas, even if snap was lost.
        if (discard_rows_ || row != (in_snap_ && counted_)) return false;
        size_t key_end = arg_start;
        while (key_end < len && line[key_end] != ' ') {
            ++key_end;
        }
        const size_t key_len = key_end - arg_start;
        if (key_len == 0 || key_len > MAX_KEY || key_end >= len) {
            return false;
        }
        const size_t val_start = key_end + 1;
        const size_t raw_val_len = len - val_start;
        if (raw_val_len == 0) {
            return false;
        }
        const size_t val_len = utf8_clamp_len(line + val_start, raw_val_len, MAX_VAL);

        enter_monitor(now_ms);

        if (in_snap_) {
            const size_t before = staging_.count;
            if (raw_val_len > MAX_VAL) return false;
            upsert(staging_, line + arg_start, key_len, line + val_start, val_len);
            return staging_.count == before + 1; // reject overflow and duplicates
        }

        if (upsert(entries_, line + arg_start, key_len, line + val_start, val_len)) {
            dirty_ = true;
        }
        if (key_len == 9 && std::memcmp(line + arg_start, "host.name", 9) == 0) {
            const char* hn = find_key(entries_, "host.name");
            if (hn != nullptr && hn[0] != '\0') {
                if (!has_host_name_ || std::strcmp(host_name_, hn) != 0) {
                    const size_t hn_len = std::strlen(hn);
                    std::memcpy(host_name_, hn, hn_len + 1);
                    has_host_name_ = true;
                    dirty_ = true;
                }
            }
        }
        return true;
    }

    if (verb_eq(line, verb_len, "del")) {
        size_t key_end = arg_start;
        while (key_end < len && line[key_end] != ' ') {
            ++key_end;
        }
        const size_t key_len = key_end - arg_start;
        if (key_len == 0 || key_len > MAX_KEY || key_end != len) {
            return false;
        }
        char key_buf[MAX_KEY + 1];
        std::memcpy(key_buf, line + arg_start, key_len);
        key_buf[key_len] = '\0';

        abandon_snap();
        enter_monitor(now_ms);

        if (remove_key(entries_, key_buf)) {
            dirty_ = true;
        }
        if (std::strcmp(key_buf, "host.name") == 0 && has_host_name_) {
            has_host_name_ = false;
            host_name_[0] = '\0';
            dirty_ = true;
        }
        return true;
    }

    uint32_t duration = OVERLAY_MS;
    const bool timed = verb_eq(line, verb_len, "evtms");
    if (timed) {
        duration = 0;
        while (arg_start < len && line[arg_start] != ' ') {
            const char c = line[arg_start++];
            if (c < '0' || c > '9') return false;
            duration = duration * 10 + static_cast<uint32_t>(c - '0');
            if (duration > 60000) return false;
        }
        if (duration == 0 || ++arg_start >= len) return false;
    }
    if (timed || verb_eq(line, verb_len, "evt")) {
        size_t lvl_end = arg_start;
        while (lvl_end < len && line[lvl_end] != ' ') {
            ++lvl_end;
        }
        if (lvl_end >= len) {
            return false;
        }
        Level new_level = Level::Info;
        if (!parse_level(line + arg_start, lvl_end - arg_start, new_level)) {
            return false;
        }

        const size_t key_start = lvl_end + 1;
        size_t key_end = key_start;
        while (key_end < len && line[key_end] != ' ') {
            ++key_end;
        }
        const size_t key_len = key_end - key_start;
        if (key_len == 0 || key_len > MAX_KEY) {
            return false;
        }

        const char* text_ptr = "";
        size_t text_len = 0;
        if (key_end < len) {
            const size_t text_start = key_end + 1;
            const size_t raw_text_len = len - text_start;
            text_ptr = line + text_start;
            text_len = utf8_clamp_len(text_ptr, raw_text_len, MAX_VAL);
        }

        abandon_snap();
        enter_monitor(now_ms);

        const bool active_unexpired =
            overlay_.active &&
            static_cast<uint32_t>(now_ms - overlay_.start_ms) < overlay_ms_;

        if (!active_unexpired ||
            static_cast<uint8_t>(new_level) >= static_cast<uint8_t>(overlay_.level)) {
            overlay_.active = true;
            overlay_.level = new_level;
            std::memcpy(overlay_.key, line + key_start, key_len);
            overlay_.key[key_len] = '\0';
            if (text_len > 0) {
                std::memcpy(overlay_.text, text_ptr, text_len);
            }
            overlay_.text[text_len] = '\0';
            overlay_ms_ = duration;
            overlay_.start_ms = now_ms;
            dirty_ = true;
        }
        return true;
    }

    return false;
}

bool Core::tick(uint32_t now_ms) {
    if (in_snap_ && static_cast<uint32_t>(now_ms - snap_start_ms_) >= SNAP_TIMEOUT_MS) {
        abandon_snap();
        discard_rows_ = true;
    }

    if (overlay_.active && static_cast<uint32_t>(now_ms - overlay_.start_ms) >= overlay_ms_) {
        overlay_.active = false;
        dirty_ = true;
    }

    if (identifying_ && static_cast<uint32_t>(now_ms - identify_start_ms_) >= IDENTIFY_MS) {
        identifying_ = false;
        dirty_ = true;
    }

    if (state_ == State::Monitor &&
        static_cast<uint32_t>(now_ms - last_host_ms_) >= SILENCE_TIMEOUT_MS) {
        abandon_snap();
        enter_idle(now_ms);
    }

    if (state_ == State::UnnamedIdle || state_ == State::NamedIdle) {
        if (hi_pending_ || static_cast<uint32_t>(now_ms - last_hi_ms_) >= HI_INTERVAL_MS) {
            hi_pending_ = false;
            last_hi_ms_ = now_ms;
            return true;
        }
    }

    return false;
}

void Core::enter_monitor(uint32_t now_ms) {
    last_host_ms_ = now_ms;
    if (state_ != State::Monitor) {
        state_ = State::Monitor;
        hi_pending_ = false;
        dirty_ = true;
    }
}

void Core::enter_idle(uint32_t now_ms) {
    const State target = has_host_name_ ? State::NamedIdle : State::UnnamedIdle;
    const bool had_visible = (state_ != target) || (entries_.count > 0) ||
                             overlay_.active || identifying_;

    // Retain only user choices while powered. A complete snapshot replaces them.
    size_t kept = 0;
    for (size_t i = 0; i < entries_.count; ++i) {
        const char* key = entries_.items[i].key;
        if (std::strcmp(key, "cfg.brightness") == 0 || std::strcmp(key, "cfg.quiet") == 0 ||
            std::strcmp(key, "cfg.rotation") == 0 || std::strcmp(key, "cfg.face") == 0) {
            entries_.items[kept++] = entries_.items[i];
        }
    }
    entries_.count = kept;
    overlay_ = Overlay{};
    identifying_ = false;
    state_ = target;

    if (had_visible) {
        dirty_ = true;
        hi_pending_ = true;
        last_hi_ms_ = now_ms;
    }
}

void Core::abandon_snap() {
    discard_rows_ = counted_ = false;
    in_snap_ = false;
    staging_.count = 0;
}

bool Core::upsert(Table& table,
                  const char* key,
                  size_t key_len,
                  const char* val,
                  size_t val_len) {
    for (size_t i = 0; i < table.count; ++i) {
        if (std::strlen(table.items[i].key) == key_len &&
            std::memcmp(table.items[i].key, key, key_len) == 0) {
            if (std::strlen(table.items[i].val) == val_len &&
                std::memcmp(table.items[i].val, val, val_len) == 0) {
                return false;
            }
            if (val_len > 0) {
                std::memcpy(table.items[i].val, val, val_len);
            }
            table.items[i].val[val_len] = '\0';
            return true;
        }
    }
    if (table.count >= MAX_ENTRIES) {
        return false;
    }
    Entry& dst = table.items[table.count++];
    std::memcpy(dst.key, key, key_len);
    dst.key[key_len] = '\0';
    if (val_len > 0) {
        std::memcpy(dst.val, val, val_len);
    }
    dst.val[val_len] = '\0';
    return true;
}

bool Core::remove_key(Table& table, const char* key) {
    for (size_t i = 0; i < table.count; ++i) {
        if (std::strcmp(table.items[i].key, key) == 0) {
            for (size_t j = i + 1; j < table.count; ++j) {
                table.items[j - 1] = table.items[j];
            }
            --table.count;
            table.items[table.count] = Entry{};
            return true;
        }
    }
    return false;
}

const char* Core::find_key(const Table& table, const char* key) {
    if (key == nullptr) {
        return nullptr;
    }
    for (size_t i = 0; i < table.count; ++i) {
        if (std::strcmp(table.items[i].key, key) == 0) {
            return table.items[i].val;
        }
    }
    return nullptr;
}

bool Core::tables_equal(const Table& a, const Table& b) {
    if (a.count != b.count) {
        return false;
    }
    for (size_t i = 0; i < a.count; ++i) {
        if (std::strcmp(a.items[i].key, b.items[i].key) != 0 ||
            std::strcmp(a.items[i].val, b.items[i].val) != 0) {
            return false;
        }
    }
    return true;
}

size_t Core::utf8_clamp_len(const char* s, size_t len, size_t max_bytes) {
    if (len <= max_bytes) {
        return len;
    }
    size_t cut = max_bytes;
    while (cut > 0 && (static_cast<unsigned char>(s[cut]) & 0xC0u) == 0x80u) {
        --cut;
    }
    return cut;
}

const char* Core::get(const char* key) const {
    return find_key(entries_, key);
}

const Entry* Core::entry(size_t index) const {
    if (index >= entries_.count) {
        return nullptr;
    }
    return &entries_.items[index];
}

bool Core::quiet() const {
    const char* v = get("cfg.quiet");
    if (v == nullptr) {
        return false;
    }
    return std::strcmp(v, "1") == 0 ||
           std::strcmp(v, "true") == 0 ||
           std::strcmp(v, "on") == 0;
}

uint8_t Core::brightness() const {
    const char* v = get("cfg.brightness");
    uint32_t parsed = 0;
    if (!parse_uint(v, parsed)) {
        return 128;
    }
    return parsed > 255u ? static_cast<uint8_t>(255) : static_cast<uint8_t>(parsed);
}

uint8_t Core::rotation() const {
    const char* v = get("cfg.rotation");
    uint32_t parsed = 0;
    if (!parse_uint(v, parsed)) {
        return 0;
    }
    switch (parsed) {
        case 0:
            return 0;
        case 1:
        case 90:
            return 1;
        case 2:
        case 180:
            return 2;
        case 3:
        case 270:
            return 3;
        default:
            return 0;
    }
}

const char* Core::face() const {
    const char* v = get("cfg.face");
    return v != nullptr ? v : "";
}

bool Core::consume_dirty() {
    const bool was_dirty = dirty_;
    dirty_ = false;
    return was_dirty;
}

bool Core::consume_boot_requested() {
    const bool was_requested = boot_requested_;
    boot_requested_ = false;
    return was_requested;
}

static inline char ascii_lower(char ch) {
    return (ch >= 'A' && ch <= 'Z') ? static_cast<char>(ch + ('a' - 'A')) : ch;
}

bool is_hot_metric(const char* hot_csv, const char* token) {
    if (hot_csv == nullptr || hot_csv[0] == '\0' || token == nullptr || token[0] == '\0') {
        return false;
    }
    if (std::strncmp(token, "sys.", 4) == 0 && token[4] != '\0') {
        token += 4;
    }
    const size_t tok_len = std::strlen(token);
    if (tok_len == 0) {
        return false;
    }

    const char* p = hot_csv;
    while (*p != '\0') {
        while (*p == ' ' || *p == ',') {
            ++p;
        }
        if (*p == '\0') {
            break;
        }
        const char* start = p;
        while (*p != '\0' && *p != ',') {
            ++p;
        }
        const char* end = p;
        while (end > start && *(end - 1) == ' ') {
            --end;
        }
        const size_t seg_len = static_cast<size_t>(end - start);
        if (seg_len == tok_len) {
            bool eq = true;
            for (size_t i = 0; i < tok_len; ++i) {
                if (ascii_lower(start[i]) != ascii_lower(token[i])) {
                    eq = false;
                    break;
                }
            }
            if (eq) {
                return true;
            }
        }
    }
    return false;
}

bool hot_blink_hidden(uint32_t now_ms, bool quiet) {
    if (quiet) {
        return false;
    }
    return (now_ms % 900u) >= 650u;
}

static bool parse_progress_pct(const char* raw, uint8_t& out_pct) {
    if (raw == nullptr) {
        return false;
    }
    size_t i = 0;
    while (raw[i] == ' ') {
        ++i;
    }
    if (raw[i] < '0' || raw[i] > '9') {
        return false;
    }
    uint32_t val = 0;
    while (raw[i] >= '0' && raw[i] <= '9') {
        if (val < 1000u) {
            val = val * 10u + static_cast<uint32_t>(raw[i] - '0');
        }
        ++i;
    }
    if (raw[i] == '.' && raw[i + 1] >= '0' && raw[i + 1] <= '9') {
        if (raw[i + 1] >= '5') {
            ++val;
        }
        ++i;
        while (raw[i] >= '0' && raw[i] <= '9') {
            ++i;
        }
    }
    if (raw[i] == '%') {
        ++i;
    }
    while (raw[i] == ' ') {
        ++i;
    }
    if (raw[i] != '\0') {
        return false;
    }
    out_pct = val > 100u ? static_cast<uint8_t>(100) : static_cast<uint8_t>(val);
    return true;
}

static void copy_label(char (&dst)[MAX_VAL + 1], const char* src) {
    if (src == nullptr) {
        dst[0] = '\0';
        return;
    }
    size_t n = std::strlen(src);
    if (n > MAX_VAL) {
        n = MAX_VAL;
    }
    std::memcpy(dst, src, n);
    dst[n] = '\0';
}

ProgressView read_progress(const Core& core) {
    ProgressView out{};
    const char* p_label = core.get("progress.label");
    const char* p_id = core.get("progress.id");
    const char* p_state = core.get("progress.state");
    const char* p_pct = core.get("progress.pct");

    const bool has_structured =
        (p_label != nullptr && p_label[0] != '\0') ||
        (p_id != nullptr && p_id[0] != '\0') ||
        (p_state != nullptr && p_state[0] != '\0') ||
        (p_pct != nullptr && p_pct[0] != '\0');

    if (has_structured) {
        out.active = true;
        if (p_state != nullptr) {
            out.waiting = (std::strcmp(p_state, "waiting") == 0 ||
                           std::strcmp(p_state, "WAIT") == 0);
        }
        uint8_t parsed = 0;
        if (parse_progress_pct(p_pct, parsed)) {
            out.has_pct = true;
            out.pct = parsed;
        }
        if (p_label != nullptr && p_label[0] != '\0') {
            copy_label(out.label, p_label);
        } else if (p_id != nullptr && p_id[0] != '\0') {
            copy_label(out.label, p_id);
        } else {
            copy_label(out.label, "TASK");
        }
        return out;
    }

    // Legacy fallback: single `progress.<name> <val>` metric
    for (size_t i = 0; i < core.entry_count(); ++i) {
        const Entry* e = core.entry(i);
        if (e == nullptr || std::strncmp(e->key, "progress.", 9) != 0 || e->val[0] == '\0') {
            continue;
        }
        const char* sub = e->key + 9;
        if (std::strcmp(sub, "count") == 0) {
            continue;
        }
        out.active = true;
        uint8_t parsed = 0;
        if (parse_progress_pct(e->val, parsed)) {
            out.has_pct = true;
            out.pct = parsed;
            if (sub[0] != '\0' && std::strcmp(sub, "pct") != 0 &&
                std::strcmp(sub, "value") != 0) {
                copy_label(out.label, sub);
            } else {
                copy_label(out.label, "PROGRESS");
            }
        } else {
            copy_label(out.label, e->val);
        }
        return out;
    }

    return out;
}

BadgeList read_badges(const Core& core) {
    return parse_badge_csv(core.get("badge.active"));
}

} // namespace suzu
