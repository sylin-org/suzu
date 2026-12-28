#define SUZU_BADGES_TFT
#include "suzu_core.hpp"

#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iostream>
#include <string>
#include <vector>

namespace {

int g_failures = 0;

void fail(const std::string& where, const std::string& msg) {
    std::cerr << "FAIL [" << where << "]: " << msg << "\n";
    ++g_failures;
}

#define CHECK(cond, msg)                                                     \
    do {                                                                     \
        if (!(cond)) {                                                       \
            fail(__func__, (msg));                                           \
        }                                                                    \
    } while (false)

bool parse_u32(const std::string& s, uint32_t& out) {
    if (s.empty()) {
        return false;
    }
    char* end = nullptr;
    unsigned long v = std::strtoul(s.c_str(), &end, 10);
    if (end == nullptr || *end != '\0') {
        return false;
    }
    out = static_cast<uint32_t>(v);
    return true;
}

bool parse_size(const std::string& s, size_t& out) {
    uint32_t v = 0;
    if (!parse_u32(s, v)) {
        return false;
    }
    out = static_cast<size_t>(v);
    return true;
}

bool parse_bool(const std::string& s, bool& out) {
    if (s == "true") {
        out = true;
        return true;
    }
    if (s == "false") {
        out = false;
        return true;
    }
    return false;
}

const char* state_name(suzu::State s) {
    switch (s) {
        case suzu::State::UnnamedIdle:
            return "UnnamedIdle";
        case suzu::State::Monitor:
            return "Monitor";
        case suzu::State::NamedIdle:
            return "NamedIdle";
    }
    return "Unknown";
}

const char* level_name(suzu::Level lvl) {
    switch (lvl) {
        case suzu::Level::Info:
            return "info";
        case suzu::Level::Ok:
            return "ok";
        case suzu::Level::Warn:
            return "warn";
        case suzu::Level::Error:
            return "error";
    }
    return "unknown";
}

std::vector<std::string> split_ws(const std::string& s) {
    std::vector<std::string> parts;
    size_t i = 0;
    while (i < s.size()) {
        while (i < s.size() && (s[i] == ' ' || s[i] == '\t')) {
            ++i;
        }
        if (i >= s.size()) {
            break;
        }
        size_t j = i;
        while (j < s.size() && s[j] != ' ' && s[j] != '\t') {
            ++j;
        }
        parts.push_back(s.substr(i, j - i));
        i = j;
    }
    return parts;
}

bool is_blank_or_comment(const std::string& line) {
    for (char c : line) {
        if (c == ' ' || c == '\t') {
            continue;
        }
        return c == '#';
    }
    return true;
}

void run_transcript(const std::string& path) {
    std::ifstream in(path);
    if (!in.is_open()) {
        fail(path, "unable to open transcript file");
        return;
    }

    suzu::Core core;
    std::string raw;
    size_t line_no = 0;

    while (std::getline(in, raw)) {
        ++line_no;
        if (!raw.empty() && raw.back() == '\r') {
            raw.pop_back();
        }
        if (is_blank_or_comment(raw)) {
            continue;
        }

        const std::string loc = path + ":" + std::to_string(line_no);

        if (raw.rfind("rx ", 0) == 0) {
            const size_t sp = raw.find(' ', 3);
            if (sp == std::string::npos) {
                fail(loc, "malformed rx directive (missing space after timestamp)");
                continue;
            }
            uint32_t ts = 0;
            if (!parse_u32(raw.substr(3, sp - 3), ts)) {
                fail(loc, "invalid rx timestamp");
                continue;
            }
            const std::string wire = raw.substr(sp + 1);
            core.feed_line(wire.c_str(), ts);
            continue;
        }

        const std::vector<std::string> tok = split_ws(raw);
        if (tok.empty()) {
            continue;
        }

        if (tok[0] == "reset") {
            uint32_t ts = 0;
            if (tok.size() != 2 || !parse_u32(tok[1], ts)) {
                fail(loc, "malformed reset directive");
                continue;
            }
            core.reset(ts);
            continue;
        }

        if (tok[0] == "tick") {
            uint32_t ts = 0;
            bool expect_hi = false;
            if (tok.size() == 2 && parse_u32(tok[1], ts)) {
                expect_hi = false;
            } else if (tok.size() == 4 && parse_u32(tok[1], ts) &&
                       tok[2] == "->" && tok[3] == "hi") {
                expect_hi = true;
            } else {
                fail(loc, "malformed tick directive");
                continue;
            }
            const bool actual_hi = core.tick(ts);
            if (actual_hi != expect_hi) {
                fail(loc, std::string("tick(") + std::to_string(ts) + ") expected hi=" +
                              (expect_hi ? "true" : "false") + ", got " +
                              (actual_hi ? "true" : "false"));
            }
            continue;
        }

        if (tok[0] == "expect") {
            if (tok.size() < 2) {
                fail(loc, "malformed expect directive");
                continue;
            }
            const std::string& kind = tok[1];

            if (kind == "state" && tok.size() == 3) {
                const std::string actual = state_name(core.state());
                if (actual != tok[2]) {
                    fail(loc, "expected state " + tok[2] + ", got " + actual);
                }
            } else if (kind == "host" && tok.size() == 3) {
                const std::string expected = (tok[2] == "\"\"") ? "" : tok[2];
                if (expected != core.host_name()) {
                    fail(loc, "expected host '" + expected + "', got '" +
                                  core.host_name() + "'");
                }
            } else if (kind == "count" && tok.size() == 3) {
                size_t expected = 0;
                if (!parse_size(tok[2], expected)) {
                    fail(loc, "invalid count");
                } else if (core.entry_count() != expected) {
                    fail(loc, "expected count " + std::to_string(expected) +
                                  ", got " + std::to_string(core.entry_count()));
                }
            } else if (kind == "metric" && tok.size() >= 4) {
                const size_t kind_pos = raw.find(kind);
                const size_t key_pos = raw.find(tok[2], kind_pos + kind.size());
                const size_t val_pos = key_pos + tok[2].size() + 1;
                const std::string expected = raw.substr(val_pos);
                const char* actual = core.get(tok[2].c_str());
                if (actual == nullptr || expected != actual) {
                    fail(loc, "metric " + tok[2] + ": expected '" + expected +
                                  "', got " + (actual ? ("'" + std::string(actual) + "'") : "<null>"));
                }
            } else if (kind == "missing" && tok.size() == 3) {
                const char* actual = core.get(tok[2].c_str());
                if (actual != nullptr) {
                    fail(loc, "expected key '" + tok[2] + "' to be missing, got '" +
                                  actual + "'");
                }
            } else if (kind == "in_snap" && tok.size() == 3) {
                bool expected = false;
                if (!parse_bool(tok[2], expected)) {
                    fail(loc, "invalid bool for in_snap");
                } else if (core.in_snap() != expected) {
                    fail(loc, "expected in_snap=" + tok[2]);
                }
            } else if (kind == "identifying" && tok.size() == 3) {
                bool expected = false;
                if (!parse_bool(tok[2], expected)) {
                    fail(loc, "invalid bool for identifying");
                } else if (core.identifying() != expected) {
                    fail(loc, "expected identifying=" + tok[2]);
                }
            } else if (kind == "dirty" && tok.size() == 3) {
                bool expected = false;
                if (!parse_bool(tok[2], expected)) {
                    fail(loc, "invalid bool for dirty");
                } else {
                    const bool actual = core.consume_dirty();
                    if (actual != expected) {
                        fail(loc, "expected dirty=" + tok[2] + ", got " +
                                      (actual ? "true" : "false"));
                    }
                }
            } else if (kind == "boot" && tok.size() == 3) {
                bool expected = false;
                if (!parse_bool(tok[2], expected)) {
                    fail(loc, "invalid bool for boot");
                } else {
                    const bool actual = core.consume_boot_requested();
                    if (actual != expected) {
                        fail(loc, "expected boot=" + tok[2] + ", got " +
                                      (actual ? "true" : "false"));
                    }
                }
            } else if (kind == "overlay") {
                const suzu::Overlay& ov = core.overlay();
                if (tok.size() == 3 && tok[2] == "none") {
                    if (ov.active) {
                        fail(loc, "expected overlay none, got active overlay");
                    }
                } else if (tok.size() >= 4) {
                    if (!ov.active) {
                        fail(loc, "expected active overlay, got none");
                    } else {
                        const std::string actual_lvl = level_name(ov.level);
                        std::string expected_text;
                        if (tok.size() > 4) {
                            const size_t lpos = raw.find(tok[2], raw.find(kind) + kind.size());
                            const size_t kpos = raw.find(tok[3], lpos + tok[2].size());
                            expected_text = raw.substr(kpos + tok[3].size() + 1);
                        }
                        if (actual_lvl != tok[2] || tok[3] != ov.key ||
                            expected_text != ov.text) {
                            fail(loc, "overlay mismatch: got (" + actual_lvl + ", " +
                                          ov.key + ", '" + ov.text + "')");
                        }
                    }
                } else {
                    fail(loc, "malformed expect overlay directive");
                }
            } else if (kind == "scroll" && tok.size() == 9 && tok[7] == "->") {
                size_t text_len = 0;
                size_t view_chars = 0;
                uint32_t now_ms = 0;
                uint32_t step_ms = 0;
                bool quiet = false;
                size_t expected = 0;
                if (!parse_size(tok[2], text_len) || !parse_size(tok[3], view_chars) ||
                    !parse_u32(tok[4], now_ms) || !parse_u32(tok[5], step_ms) ||
                    !parse_bool(tok[6], quiet) || !parse_size(tok[8], expected)) {
                    fail(loc, "malformed expect scroll directive");
                } else {
                    const size_t actual = suzu::bounce_scroll_offset(
                        text_len, view_chars, now_ms, step_ms, quiet);
                    if (actual != expected) {
                        fail(loc, "scroll mismatch: expected " + std::to_string(expected) +
                                      ", got " + std::to_string(actual));
                    }
                }
            } else {
                fail(loc, "unknown or malformed expect directive");
            }
            continue;
        }

        fail(loc, "unknown transcript directive: " + tok[0]);
    }
}

void test_feed_byte_overlong_and_crlf() {
    suzu::Core core;
    CHECK(core.consume_dirty(), "initial dirty should be true");

    // Feed CRLF line byte-by-byte
    const char* valid1 = "put host.name edge-01\r\n";
    for (size_t i = 0; valid1[i] != '\0'; ++i) {
        const bool done = core.feed_byte(static_cast<uint8_t>(valid1[i]), 100);
        if (valid1[i] == '\n') {
            CHECK(done, "CRLF valid line must execute on \\n");
        } else {
            CHECK(!done, "incomplete line must not execute");
        }
    }
    CHECK(core.state() == suzu::State::Monitor, "should be Monitor");
    CHECK(std::strcmp(core.host_name(), "edge-01") == 0, "host_name mismatch");
    CHECK(core.consume_dirty(), "dirty after put");

    // Feed an overlong line (> MAX_LINE_BYTES) byte-by-byte
    std::string overlong = "put sys.long ";
    overlong.append(suzu::MAX_LINE_BYTES + 20, 'z');
    overlong.push_back('\n');
    for (char c : overlong) {
        const bool done = core.feed_byte(static_cast<uint8_t>(c), 200);
        CHECK(!done, "overlong line must be dropped cleanly");
    }
    CHECK(core.get("sys.long") == nullptr, "overlong key must not be stored");
    CHECK(!core.consume_dirty(), "overlong drop must not set dirty");

    // Immediately follow with a valid line to verify parser recovered on '\n'
    const char* valid2 = "put sys.cpu 88\n";
    bool ok2 = false;
    for (size_t i = 0; valid2[i] != '\0'; ++i) {
        ok2 = core.feed_byte(static_cast<uint8_t>(valid2[i]), 300);
    }
    CHECK(ok2, "line after overlong drop must parse cleanly");
    CHECK(core.get("sys.cpu") != nullptr && std::strcmp(core.get("sys.cpu"), "88") == 0,
          "sys.cpu must equal 88");

    // Embedded NUL byte must abort current line cleanly until '\n'
    const uint8_t embedded_nul[] = {'p', 'u', 't', ' ', 'a', '\0', ' ', 'b', '\n'};
    for (uint8_t b : embedded_nul) {
        CHECK(!core.feed_byte(b, 400), "embedded NUL line must be rejected");
    }
    CHECK(core.get("a") == nullptr, "embedded NUL key must not be stored");
}

void test_cfg_getters_and_utf8_clamp() {
    suzu::Core core;
    CHECK(!core.quiet(), "default quiet is false");
    CHECK(core.brightness() == 128, "default brightness is 128");
    CHECK(core.rotation() == 0, "default rotation is 0");
    CHECK(std::strcmp(core.face(), "") == 0, "default face is empty");

    CHECK(core.feed_line("put cfg.quiet 1", 10), "cfg.quiet 1");
    CHECK(core.quiet(), "quiet 1");
    CHECK(core.feed_line("put cfg.quiet 0", 20), "cfg.quiet 0");
    CHECK(!core.quiet(), "quiet 0");

    CHECK(core.feed_line("put cfg.brightness 255", 30), "brightness 255");
    CHECK(core.brightness() == 255, "brightness == 255");
    CHECK(core.feed_line("put cfg.brightness 999", 40), "brightness clamp");
    CHECK(core.brightness() == 255, "brightness clamped to 255");
    CHECK(core.feed_line("put cfg.brightness bad", 50), "brightness invalid");
    CHECK(core.brightness() == 128, "invalid brightness falls back to 128");

    CHECK(core.feed_line("put cfg.rotation 90", 60), "rotation 90");
    CHECK(core.rotation() == 1, "rotation 90 -> 1");
    CHECK(core.feed_line("put cfg.rotation 270", 70), "rotation 270");
    CHECK(core.rotation() == 3, "rotation 270 -> 3");

    CHECK(core.feed_line("put cfg.face slate", 80), "face slate");
    CHECK(std::strcmp(core.face(), "slate") == 0, "face == slate");

    // UTF-8 boundary truncation when value exceeds MAX_VAL (64 bytes):
    // 62 'a's + 3-byte UTF-8 U+2603 (E2 98 83) = 65 bytes -> must truncate to 62 bytes.
    std::string line = "put sys.u ";
    line.append(62, 'a');
    line.push_back(static_cast<char>(0xE2));
    line.push_back(static_cast<char>(0x98));
    line.push_back(static_cast<char>(0x83));
    CHECK(line.size() <= suzu::MAX_LINE_BYTES, "test line within MAX_LINE_BYTES");
    CHECK(core.feed_line(line.c_str(), 90), "utf8 put accepted");
    const char* u = core.get("sys.u");
    CHECK(u != nullptr && std::strlen(u) == 62, "utf8 multi-byte char must not be split");
}

void test_millis_rollover_and_bounce_edge_cases() {
    suzu::Core core;
    const uint32_t t0 = 0xFFFFFF00u; // 256 ms before 32-bit wrap
    core.reset(t0);
    CHECK(core.tick(t0), "hi at t0");
    CHECK(core.feed_line("put host.name wrap-box", t0 + 50u), "put across wrap");
    CHECK(core.feed_line("evt warn temp hot", t0 + 100u), "evt across wrap");

    // 5999 ms after t0+100 wraps well past 0
    CHECK(!core.tick(t0 + 100u + 5999u), "no hi in Monitor");
    CHECK(core.overlay().active, "overlay still active at +5999ms across wrap");

    CHECK(!core.tick(t0 + 100u + 6000u), "no hi in Monitor");
    CHECK(!core.overlay().active, "overlay expired at +6000ms across wrap");

    // Bounce scroll edge cases
    CHECK(suzu::bounce_scroll_offset(10, 0, 500, 100, false) == 0, "view_chars=0 -> 0");
    CHECK(suzu::bounce_scroll_offset(10, 5, 500, 0, false) == 0, "step_ms=0 -> 0");
    CHECK(suzu::bounce_scroll_offset(5, 5, 500, 100, false) == 0, "exact fit -> 0");
    CHECK(suzu::bounce_scroll_offset(12, 8, 500, 100, true) == 0, "quiet -> 0");
}

void test_hot_metric_and_blink_timing() {
    CHECK(!suzu::is_hot_metric(nullptr, "cpu"), "null hot_csv -> false");
    CHECK(!suzu::is_hot_metric("", "cpu"), "empty hot_csv -> false");
    CHECK(suzu::is_hot_metric("cpu", "cpu"), "single match");
    CHECK(suzu::is_hot_metric("cpu", "sys.cpu"), "sys. prefix stripped");
    CHECK(suzu::is_hot_metric("cpu, disk , gpu", "sys.disk"), "trimmed multi match");
    CHECK(suzu::is_hot_metric("MEM,GPU", "sys.mem"), "case-insensitive match");
    CHECK(!suzu::is_hot_metric("cpuload,disk", "sys.cpu"), "no partial prefix false match");
    CHECK(!suzu::is_hot_metric("cpu,disk", "sys.mem"), "absent token -> false");

    CHECK(!suzu::hot_blink_hidden(0, false), "visible at 0 ms");
    CHECK(!suzu::hot_blink_hidden(649, false), "visible at 649 ms");
    CHECK(suzu::hot_blink_hidden(650, false), "hidden at 650 ms");
    CHECK(suzu::hot_blink_hidden(899, false), "hidden at 899 ms");
    CHECK(!suzu::hot_blink_hidden(900, false), "visible again at 900 ms");
    CHECK(!suzu::hot_blink_hidden(700, true), "quiet suppresses blink");
}

void test_read_progress_structured_and_legacy() {
    suzu::Core core;
    CHECK(!suzu::read_progress(core).active, "inactive by default");

    // Structured v0.4 keys
    CHECK(core.feed_line("put progress.id build", 10), "put progress.id");
    CHECK(core.feed_line("put progress.state running", 20), "put progress.state");
    CHECK(core.feed_line("put progress.label Compiling crate", 30), "put progress.label");
    CHECK(core.feed_line("put progress.pct 65", 40), "put progress.pct");

    suzu::ProgressView pv = suzu::read_progress(core);
    CHECK(pv.active, "structured progress active");
    CHECK(!pv.waiting, "running is not waiting");
    CHECK(pv.has_pct && pv.pct == 65, "pct == 65");
    CHECK(std::strcmp(pv.label, "Compiling crate") == 0, "label matches");

    // Waiting state without pct
    CHECK(core.feed_line("del progress.pct", 50), "del pct");
    CHECK(core.feed_line("put progress.state waiting", 60), "put waiting");
    CHECK(core.feed_line("put progress.label Approve deploy?", 70), "put wait label");
    pv = suzu::read_progress(core);
    CHECK(pv.active && pv.waiting && !pv.has_pct, "waiting without pct");
    CHECK(std::strcmp(pv.label, "Approve deploy?") == 0, "waiting label matches");

    // Legacy single-key fallback
    suzu::Core legacy;
    CHECK(legacy.feed_line("put progress.backup 42%", 10), "legacy put");
    pv = suzu::read_progress(legacy);
    CHECK(pv.active && !pv.waiting && pv.has_pct && pv.pct == 42, "legacy pct 42");
    CHECK(std::strcmp(pv.label, "backup") == 0, "legacy subkey label");
}

void test_badges_parse_and_bitmaps() {
    suzu::Core core;
    suzu::BadgeList empty = suzu::read_badges(core);
    CHECK(empty.count == 0, "no badges initially");

    CHECK(core.feed_line("put badge.active lock,ALERT,bell,lock,unknown,wrench", 10), "put badges");
    suzu::BadgeList bl = suzu::read_badges(core);
    CHECK(bl.count == 4, "deduped valid badges count 4");
    CHECK(bl.ids[0] == suzu::BadgeId::Lock, "badge 0 lock");
    CHECK(bl.ids[1] == suzu::BadgeId::Alert, "badge 1 alert");
    CHECK(bl.ids[2] == suzu::BadgeId::Bell, "badge 2 bell");
    CHECK(bl.ids[3] == suzu::BadgeId::Wrench, "badge 3 wrench");

    // Verify all 8 badges have non-empty 9x8, 12x12, and 5x5 bitmaps.
    for (size_t i = 0; i < suzu::BADGE_COUNT; ++i) {
        const auto id = static_cast<suzu::BadgeId>(i);
        bool any9x8 = false;
        for (int y = 0; y < 8; ++y) {
            for (int x = 0; x < 9; ++x) {
                if (suzu::badge_9x8_px(id, x, y)) any9x8 = true;
            }
        }
        bool any12 = false;
        for (int y = 0; y < 12; ++y) {
            for (int x = 0; x < 12; ++x) {
                if (suzu::badge_12x12_alpha(id, x, y) > 0u) any12 = true;
            }
        }
        CHECK(any9x8, "badge 9x8 bitmap non-empty");
        CHECK(any12, "badge 12x12 alpha mask non-empty");
        CHECK(suzu::BADGE_5X5[i] != 0u, "badge 5x5 bitmap non-empty");
    }

    CHECK(core.feed_line("del badge.active", 20), "del badges");
    CHECK(suzu::read_badges(core).count == 0, "badges cleared after del");
}

void test_idle_repair_and_durations() {
    suzu::Core core;
    core.reset(0);
    core.feed_line("put cfg.brightness 0", 1);
    core.feed_line("put cfg.quiet 1", 2);
    core.feed_line("put cfg.rotation 90", 3);
    core.feed_line("put sys.cpu 42", 4);
    core.feed_line("bye", 5);
    CHECK(core.brightness() == 0 && core.quiet() && core.rotation() == 1, "powered idle retains preferences");
    CHECK(core.get("sys.cpu") == nullptr, "idle clears telemetry");
    core.feed_line("put sys.cpu 43", 6);
    core.tick(30007);
    CHECK(core.brightness() == 0 && core.quiet(), "timeout retains quiet and dark");
    core.feed_line("snap 1", 31000);
    core.feed_line("row sys.cpu 10", 31001);
    CHECK(core.feed_line("end", 31002), "complete counted snapshot commits");
    CHECK(!core.quiet() && core.get("cfg.brightness") == nullptr, "replacement drops old preferences");
    core.feed_line("snap 2", 32000);
    core.feed_line("row sys.cpu 11", 32001);
    CHECK(!core.feed_line("end", 32002), "missing row");
    core.feed_line("snap 1", 33000);
    core.feed_line("row sys.cpu 11", 33001);
    core.feed_line("row sys.cpu 12", 33002);
    CHECK(!core.feed_line("end", 33003), "duplicate row");
    core.feed_line("snap", 34000);
    core.feed_line("put sys.cpu 11", 34001);
    core.feed_line("bad row", 34002);
    CHECK(!core.feed_line("end", 34003), "malformed legacy snapshot");
    core.feed_line("snap", 35000);
    core.feed_line("put sys.cpu 12", 35001);
    core.feed_line("put sys.disk 13", 36000);
    core.feed_line("end", 36001);
    CHECK(core.get("sys.disk") == nullptr, "late row cannot become a delta");
    CHECK(std::string(core.get("sys.cpu")) == "10", "failed snapshots preserve old table");
    CHECK(!core.feed_line("row sys.cpu 90", 37000), "counted row cannot become a delta");
    core.feed_line("snap 0", 38000);
    CHECK(core.feed_line("end", 38001) && core.entry_count() == 0, "next repair recovers");
    core.feed_line("evtms 900 error db down", 40000);
    core.tick(40899);
    CHECK(core.overlay().active, "short duration retained");
    core.tick(40900);
    CHECK(!core.overlay().active, "short duration expires");
    core.feed_line("evtms 60000 error db down", 41000);
    core.feed_line("evtms 2000 warn disk low", 48000);
    CHECK(std::string(core.overlay().key) == "db", "long error retains priority");
    core.feed_line("put cfg.quiet 1", 49000);
    core.reset(50000);
    CHECK(!core.quiet(), "power reset clears user preferences");
}

std::string resolve_transcript_path(const std::string& rel) {
    std::ifstream f1(rel);
    if (f1.good()) {
        return rel;
    }
    const std::string up = "../../" + rel;
    std::ifstream f2(up);
    if (f2.good()) {
        return up;
    }
    return rel;
}

} // namespace

int main(int argc, char** argv) {
    std::vector<std::string> transcripts;
    if (argc > 1) {
        for (int i = 1; i < argc; ++i) {
            transcripts.emplace_back(argv[i]);
        }
    } else {
        transcripts.push_back(resolve_transcript_path("tests/transcripts/01_lifecycle.txt"));
        transcripts.push_back(resolve_transcript_path("tests/transcripts/02_snap_repair.txt"));
        transcripts.push_back(resolve_transcript_path("tests/transcripts/03_overlays.txt"));
        transcripts.push_back(resolve_transcript_path("tests/transcripts/04_bounds_and_malformed.txt"));
        transcripts.push_back(resolve_transcript_path("tests/transcripts/05_oversubscribed_priority.txt"));
    }

    for (const std::string& path : transcripts) {
        std::cout << "Running transcript: " << path << "\n";
        run_transcript(path);
    }

    std::cout << "Running unit tests...\n";
    test_idle_repair_and_durations();
    test_feed_byte_overlong_and_crlf();
    test_cfg_getters_and_utf8_clamp();
    test_millis_rollover_and_bounce_edge_cases();
    test_hot_metric_and_blink_timing();
    test_read_progress_structured_and_legacy();
    test_badges_parse_and_bitmaps();

    if (g_failures > 0) {
        std::cerr << g_failures << " check(s) failed.\n";
        return 1;
    }
    std::cout << "All suzu_core transcript and unit checks passed.\n";
    return 0;
}
