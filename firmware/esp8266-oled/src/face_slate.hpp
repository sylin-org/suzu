#pragma once

#include <Arduino.h>
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "face.hpp"
#include "profont12.hpp"

namespace suzu::fw {

/// Slate face for 128x64 dual-color SSD1306 (top 16 hardware rows yellow, 16..63 blue).
/// Logical canvas is 64x128 portrait with runtime rotation mapping to (invert, text_flip).
class FaceSlate final : public Face {
public:
    const char* id() const override { return "slate"; }

    uint32_t cadence_ms(const suzu::Core& core) const override {
        if (core.identifying()) {
            return 250;
        }
        if (core.quiet()) {
            return 0;
        }
        const suzu::State st = core.state();
        const suzu::BadgeList badges =
            (st == suzu::State::Monitor && !core.overlay().active)
                ? suzu::read_badges(core)
                : suzu::BadgeList{};
        const int16_t text_view_px = spine_text_view_px(badges.count);

        uint32_t fastest = 0;
        auto want = [&](uint32_t ms) {
            if (ms > 0u && (fastest == 0u || ms < fastest)) {
                fastest = ms;
            }
        };

        const suzu::ProgressView prog =
            (st == suzu::State::Monitor && !core.overlay().active)
                ? suzu::read_progress(core)
                : suzu::ProgressView{};

        bool spine_overflows = false;
        if (st == suzu::State::Monitor || st == suzu::State::NamedIdle) {
            if (core.has_host_name() &&
                static_cast<int32_t>(sanitized_len(core.host_name())) * profont12::CHAR_W >
                    text_view_px) {
                spine_overflows = true;
            }
            if (prog.active) {
                char prog_text[suzu::MAX_VAL + 16] = {};
                format_progress_text(prog, prog_text, sizeof(prog_text));
                if (static_cast<int32_t>(sanitized_len(prog_text)) * profont12::CHAR_W >
                    text_view_px) {
                    spine_overflows = true;
                }
            }
        }
        if (spine_overflows) {
            want(marquee_.holding ? MARQUEE_HOLD_POLL_MS : MARQUEE_STEP_MS);
        }
        if (badges.count > BADGE_MAX_VIS) {
            const uint32_t cycle = BADGE_HOLD_MS + BADGE_PITCH * BADGE_STEP_MS;
            const uint32_t phase = badge_phase_ms_ % cycle;
            want(phase < BADGE_HOLD_MS ? BADGE_HOLD_POLL_MS : BADGE_STEP_MS);
        }
        if (st == suzu::State::Monitor && !core.overlay().active) {
            if (prog.active) {
                want(!prog.has_pct ? 60u : 125u);
            }
            const char* hot = core.get("sys.hot");
            if (hot != nullptr && hot[0] != '\0') {
                want(125u);
            }
        }
        if (fastest > 0u) {
            return fastest;
        }
        if (st == suzu::State::UnnamedIdle || st == suzu::State::NamedIdle) {
            return 2000;
        }
        return 60000;
    }

    void render(Adafruit_SSD1306& display,
                const suzu::Core& core,
                const char* chip_id,
                uint32_t now_ms,
                uint8_t rotation) const override {
        display.clearDisplay();

        const uint8_t rot = static_cast<uint8_t>(rotation & 3u);
        const Layout lay{
            /*invert=*/(rot == 2 || rot == 3),
            /*text_flip=*/(rot == 1 || rot == 2),
        };
        const bool quiet = core.quiet();

        if (core.identifying()) {
            draw_identify(display, lay, chip_id, now_ms);
            draw_spine(display, lay, core, now_ms, quiet);
            return;
        }

        const suzu::State st = core.state();
        if (st == suzu::State::UnnamedIdle) {
            draw_constellation(display, lay, now_ms, quiet);
            return;
        }

        if (st == suzu::State::NamedIdle) {
            draw_constellation(display, lay, now_ms, quiet);
            draw_spine(display, lay, core, now_ms, quiet);
            return;
        }

        // State::Monitor
        const suzu::Overlay& ov = core.overlay();
        if (ov.active) {
            draw_overlay(display, lay, ov);
        } else {
            draw_monitor(display, lay, core, now_ms, quiet);
        }
        draw_spine(display, lay, core, now_ms, quiet);
    }

private:
    static constexpr int16_t SPINE_PAD = 3;
    static constexpr int16_t SPINE_VIEW_PX = 128 - (SPINE_PAD * 2);
    static constexpr uint32_t MARQUEE_STEP_MS = 55;
    static constexpr uint32_t MARQUEE_HOLD_MS = 3000;
    static constexpr uint32_t MARQUEE_ALT_HOLD_MS = 1200;
    static constexpr uint32_t SPINE_ALT_BASE_MS = 3500;
    static constexpr uint32_t SPINE_ALT_MAX_MS = 12000;
    static constexpr uint32_t MARQUEE_HOLD_POLL_MS = 100;
    static constexpr int16_t BADGE_W = 9;
    static constexpr int16_t BADGE_H = 8;
    static constexpr int16_t BADGE_GAP = 2;
    static constexpr int16_t BADGE_PITCH = BADGE_W + BADGE_GAP; // 11 px
    static constexpr uint8_t BADGE_MAX_VIS = 3;
    static constexpr uint32_t BADGE_HOLD_MS = 3000;
    static constexpr uint32_t BADGE_STEP_MS = 55;
    static constexpr uint32_t BADGE_HOLD_POLL_MS = 100;
    static constexpr int16_t CANVAS_W = 48;
    static constexpr size_t MAX_SYS_ROWS = 4;

    static int16_t badge_region_start(uint8_t badge_count) {
        if (badge_count == 0u) {
            return 128;
        }
        const uint8_t vis = badge_count > BADGE_MAX_VIS ? BADGE_MAX_VIS : badge_count;
        const int16_t win_w = static_cast<int16_t>(vis * BADGE_W + (vis - 1u) * BADGE_GAP);
        // Layout: [text 0..div_v) | 1px divider at div_v | 2px gap | badges | 2px right pad
        return static_cast<int16_t>(128 - 2 - win_w - 3);
    }

    static int16_t spine_text_view_px(uint8_t badge_count) {
        if (badge_count == 0u) {
            return SPINE_VIEW_PX;
        }
        const int16_t div_v = badge_region_start(badge_count);
        const int16_t view = static_cast<int16_t>(div_v - 4);
        return view > 16 ? view : 16;
    }

    struct MarqueeState {
        char last_name[suzu::MAX_VAL + 1] = {};
        int32_t offset_px = 0;
        int8_t dir = 1;
        bool holding = true;
        uint32_t phase_ms = 0;
    };
    struct SpineToggleState {
        bool active = false;
        bool show_prog = false;
        uint32_t switched_ms = 0;
    };
    mutable MarqueeState marquee_{};
    mutable SpineToggleState spine_toggle_{};
    mutable uint32_t badge_phase_ms_ = 0;

    static void format_progress_text(const suzu::ProgressView& prog, char* dst, size_t dst_cap) {
        if (prog.waiting && prog.has_pct) {
            std::snprintf(dst, dst_cap, "WAIT %s %u%%", prog.label, static_cast<unsigned>(prog.pct));
        } else if (prog.waiting) {
            std::snprintf(dst, dst_cap, "WAIT %s", prog.label);
        } else if (prog.has_pct) {
            std::snprintf(dst, dst_cap, "%s %u%%", prog.label, static_cast<unsigned>(prog.pct));
        } else {
            std::snprintf(dst, dst_cap, "%s", prog.label);
        }
    }

    struct Layout {
        bool invert;
        bool text_flip;

        int16_t num_u() const { return invert ? 16 : 0; }
        int16_t band_x() const { return invert ? 0 : 48; }
    };

    static inline constexpr char GLYPH_KEYS[] =
        "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-_.:/%!?+~ ";

    // 3x5 bitmap table (bits 14..0 row-major MSB first).
    static inline const uint16_t GLYPH_BITS[47] PROGMEM = {
        0x7b6f, 0x2c97, 0x62a7, 0x628e, 0x5bc9, 0x798e, 0x39aa, 0x7292, 0x2aaa, 0x2ace,
        0x2bed, 0x6bae, 0x3923, 0x6b6e, 0x79a7, 0x79a4, 0x396b, 0x5bed, 0x7497, 0x126a,
        0x5bad, 0x4927, 0x5fed, 0x5ffd, 0x2b6a, 0x6ba4, 0x2b7b, 0x6bad, 0x388e, 0x7492,
        0x5b6f, 0x5b6a, 0x5bfd, 0x5aad, 0x5a92, 0x72a7,
        0x01c0, 0x0007, 0x0002, 0x0410, 0x12a4, 0x52a5, 0x2482, 0x6282, 0x05d0, 0x0780,
        0x0000,
    };

    static inline constexpr int8_t STARS[6][2] = {
        {8, 33}, {34, 27}, {24, 57}, {11, 77}, {37, 84}, {30, 99},
    };

    static inline constexpr int8_t ORBIT_DX[4] = {0, 1, 0, -1};
    static inline constexpr int8_t ORBIT_DY[4] = {0, 0, 1, -1};

    // --- Logical 64x128 drawing primitives ---

    static void px(Adafruit_SSD1306& d, const Layout& lay, int16_t x, int16_t y) {
        if (x < 0 || x >= 64 || y < 0 || y >= 128) {
            return;
        }
        if (lay.invert) {
            d.drawPixel(127 - y, x, SSD1306_WHITE);
        } else {
            d.drawPixel(y, 63 - x, SSD1306_WHITE);
        }
    }

    static void rect_color(Adafruit_SSD1306& d,
                           const Layout& lay,
                           int16_t x,
                           int16_t y,
                           int16_t w,
                           int16_t h,
                           uint16_t color) {
        if (w <= 0 || h <= 0) {
            return;
        }
        if (x < 0) {
            w += x;
            x = 0;
        }
        if (y < 0) {
            h += y;
            y = 0;
        }
        if (x + w > 64) {
            w = 64 - x;
        }
        if (y + h > 128) {
            h = 128 - y;
        }
        if (w <= 0 || h <= 0) {
            return;
        }
        if (lay.invert) {
            d.fillRect(128 - y - h, x, h, w, color);
        } else {
            d.fillRect(y, 64 - x - w, h, w, color);
        }
    }

    static void rect(Adafruit_SSD1306& d,
                     const Layout& lay,
                     int16_t x,
                     int16_t y,
                     int16_t w,
                     int16_t h) {
        rect_color(d, lay, x, y, w, h, SSD1306_WHITE);
    }

    static void line(Adafruit_SSD1306& d,
                     const Layout& lay,
                     int16_t x0,
                     int16_t y0,
                     int16_t x1,
                     int16_t y1) {
        int16_t dx = x1 - x0;
        if (dx < 0) dx = -dx;
        int16_t dy = y1 - y0;
        if (dy > 0) dy = -dy;
        const int16_t sx = (x0 < x1) ? 1 : -1;
        const int16_t sy = (y0 < y1) ? 1 : -1;
        int16_t err = dx + dy;
        for (;;) {
            px(d, lay, x0, y0);
            if (x0 == x1 && y0 == y1) {
                return;
            }
            const int16_t e2 = 2 * err;
            if (e2 >= dy) {
                err += dy;
                x0 += sx;
            }
            if (e2 <= dx) {
                err += dx;
                y0 += sy;
            }
        }
    }

    // --- 3x5 bitmap font & UTF-8 -> ASCII sanitization ---

    static uint16_t glyph_bits(char ch) {
        if (ch >= 'a' && ch <= 'z') {
            ch = static_cast<char>(ch - ('a' - 'A'));
        }
        for (size_t i = 0; i < 47; ++i) {
            if (GLYPH_KEYS[i] == ch) {
                return pgm_read_word(&GLYPH_BITS[i]);
            }
        }
        // Fallback '?' at index 43
        return pgm_read_word(&GLYPH_BITS[43]);
    }

    static char map_ascii(char ch) {
        if (ch >= 'a' && ch <= 'z') {
            ch = static_cast<char>(ch - ('a' - 'A'));
        }
        for (size_t i = 0; i < 47; ++i) {
            if (GLYPH_KEYS[i] == ch) {
                return ch;
            }
        }
        return '?';
    }

    static size_t sanitize_text(const char* src, char* dst, size_t dst_cap) {
        if (src == nullptr || dst_cap == 0) {
            if (dst_cap > 0) dst[0] = '\0';
            return 0;
        }
        size_t out = 0;
        for (size_t i = 0; src[i] != '\0' && out + 1 < dst_cap;) {
            const uint8_t b = static_cast<uint8_t>(src[i]);
            if (b < 0x80u) {
                dst[out++] = map_ascii(static_cast<char>(b));
                ++i;
            } else {
                // Consume entire UTF-8 codepoint as a single '?'
                dst[out++] = '?';
                ++i;
                while (src[i] != '\0' &&
                       (static_cast<uint8_t>(src[i]) & 0xC0u) == 0x80u) {
                    ++i;
                }
            }
        }
        dst[out] = '\0';
        return out;
    }

    static size_t sanitized_len(const char* src) {
        if (src == nullptr) {
            return 0;
        }
        size_t count = 0;
        for (size_t i = 0; src[i] != '\0';) {
            const uint8_t b = static_cast<uint8_t>(src[i]);
            ++count;
            ++i;
            if (b >= 0x80u) {
                while (src[i] != '\0' &&
                       (static_cast<uint8_t>(src[i]) & 0xC0u) == 0x80u) {
                    ++i;
                }
            }
        }
        return count;
    }

    static void text_at(Adafruit_SSD1306& d,
                        const Layout& lay,
                        int16_t x,
                        int16_t y,
                        const char* text,
                        size_t len,
                        int16_t scale = 1) {
        for (size_t i = 0; i < len; ++i) {
            const uint16_t bits = glyph_bits(text[i]);
            for (int16_t row = 0; row < 5; ++row) {
                for (int16_t col = 0; col < 3; ++col) {
                    if (bits & (1u << (14 - row * 3 - col))) {
                        rect(d, lay, x + col * scale, y + row * scale, scale, scale);
                    }
                }
            }
            x += 4 * scale;
        }
    }

    static void centered(Adafruit_SSD1306& d,
                         const Layout& lay,
                         int16_t y,
                         const char* text,
                         int16_t scale = 1,
                         int16_t dx = 0) {
        char buf[suzu::MAX_VAL + 1];
        const size_t len = sanitize_text(text, buf, sizeof(buf));
        if (len == 0) {
            return;
        }
        const int16_t width = static_cast<int16_t>((len * 4 - 1) * scale);
        int16_t pad = (CANVAS_W - width) / 2;
        if (pad < 0) pad = 0;
        text_at(d, lay, lay.num_u() + pad + dx, y, buf, len, scale);
    }

    // --- Yellow identity spine (ProFont 12: 6x12 pixel-exact, ALL CAPS) ---

    static size_t sanitize_spine(const char* src, char* dst, size_t dst_cap) {
        if (src == nullptr || dst_cap == 0) {
            if (dst_cap > 0) dst[0] = '\0';
            return 0;
        }
        size_t out = 0;
        for (size_t i = 0; src[i] != '\0' && out + 1 < dst_cap;) {
            uint8_t b = static_cast<uint8_t>(src[i]);
            if (b >= 'a' && b <= 'z') {
                b = static_cast<uint8_t>(b - ('a' - 'A'));
            }
            if (b >= profont12::FIRST_CH && b <= profont12::LAST_CH) {
                dst[out++] = static_cast<char>(b);
                ++i;
            } else if (b < 0x80u) {
                dst[out++] = '?';
                ++i;
            } else {
                dst[out++] = '?';
                ++i;
                while (src[i] != '\0' &&
                       (static_cast<uint8_t>(src[i]) & 0xC0u) == 0x80u) {
                    ++i;
                }
            }
        }
        dst[out] = '\0';
        return out;
    }

    int32_t update_marquee(const char* name,
                           size_t len,
                           int16_t view_px,
                           uint32_t now_ms,
                           bool quiet,
                           uint32_t hold_ms) const {
        const int32_t total_px = static_cast<int32_t>(len) * profont12::CHAR_W;
        const int32_t max_px = total_px - view_px;
        if (max_px <= 0 || quiet) {
            if (std::strcmp(marquee_.last_name, name) != 0) {
                std::strncpy(marquee_.last_name, name, sizeof(marquee_.last_name) - 1);
                marquee_.last_name[sizeof(marquee_.last_name) - 1] = '\0';
            }
            marquee_.offset_px = 0;
            marquee_.dir = 1;
            marquee_.holding = true;
            marquee_.phase_ms = now_ms;
            return 0;
        }

        if (std::strcmp(marquee_.last_name, name) != 0) {
            std::strncpy(marquee_.last_name, name, sizeof(marquee_.last_name) - 1);
            marquee_.last_name[sizeof(marquee_.last_name) - 1] = '\0';
            marquee_.offset_px = 0;
            marquee_.dir = 1;
            marquee_.holding = true;
            marquee_.phase_ms = now_ms;
            return 0;
        }

        if (marquee_.offset_px > max_px) {
            marquee_.offset_px = max_px;
        }

        const uint32_t elapsed = static_cast<uint32_t>(now_ms - marquee_.phase_ms);
        if (marquee_.holding) {
            if (elapsed >= hold_ms) {
                marquee_.holding = false;
                marquee_.phase_ms = now_ms;
                marquee_.offset_px += marquee_.dir;
                if (marquee_.offset_px >= max_px) {
                    marquee_.offset_px = max_px;
                    marquee_.dir = -1;
                    marquee_.holding = true;
                } else if (marquee_.offset_px <= 0) {
                    marquee_.offset_px = 0;
                    marquee_.dir = 1;
                    marquee_.holding = true;
                }
            }
        } else if (elapsed >= MARQUEE_STEP_MS) {
            marquee_.phase_ms = now_ms;
            marquee_.offset_px += marquee_.dir;
            if (marquee_.offset_px >= max_px) {
                marquee_.offset_px = max_px;
                marquee_.dir = -1;
                marquee_.holding = true;
            } else if (marquee_.offset_px <= 0) {
                marquee_.offset_px = 0;
                marquee_.dir = 1;
                marquee_.holding = true;
            }
        }

        return marquee_.offset_px;
    }

    static void xor_spine_span(Adafruit_SSD1306& d,
                               const Layout& lay,
                               int16_t v0,
                               int16_t v1) {
        if (v0 < 0) v0 = 0;
        if (v1 > 128) v1 = 128;
        if (v1 <= v0) {
            return;
        }
        const int16_t span = static_cast<int16_t>(v1 - v0);
        const int16_t y = lay.text_flip ? static_cast<int16_t>(128 - v1) : v0;
        rect_color(d, lay, lay.band_x(), y, 16, span, SSD1306_INVERSE);
    }

    void draw_spine_badges(Adafruit_SSD1306& d,
                           const Layout& lay,
                           const suzu::BadgeList& badges,
                           uint32_t now_ms,
                           bool quiet) const {
        if (badges.count == 0u) {
            return;
        }
        const int16_t bx = lay.band_x();
        const uint8_t vis = badges.count > BADGE_MAX_VIS ? BADGE_MAX_VIS : badges.count;
        const int16_t win_w = static_cast<int16_t>(vis * BADGE_W + (vis - 1u) * BADGE_GAP);
        const int16_t win_v0 = static_cast<int16_t>(128 - 2 - win_w);
        const int16_t win_v1 = 126;
        const int16_t div_v = static_cast<int16_t>(win_v0 - 3);

        // Crisp 1 px vertical divider matched to ProFont 12's exact 8 px cap-height (rows 2..9).
        for (int16_t r = 2; r <= 9; ++r) {
            if (lay.text_flip) {
                px(d, lay, bx + 1 + r, 127 - div_v);
            } else {
                px(d, lay, bx + 14 - r, div_v);
            }
        }

        uint8_t base_slot = 0u;
        int16_t slide_px = 0;
        const bool scrolling = (badges.count > BADGE_MAX_VIS) && !quiet;
        if (scrolling) {
            badge_phase_ms_ = now_ms;
            const uint32_t cycle = BADGE_HOLD_MS + BADGE_PITCH * BADGE_STEP_MS;
            const uint32_t step_idx = now_ms / cycle;
            const uint32_t rem = now_ms % cycle;
            base_slot = static_cast<uint8_t>(step_idx % badges.count);
            if (rem >= BADGE_HOLD_MS) {
                slide_px = static_cast<int16_t>((rem - BADGE_HOLD_MS) / BADGE_STEP_MS);
                if (slide_px >= BADGE_PITCH) {
                    slide_px = BADGE_PITCH - 1;
                }
            }
        }

        const uint8_t draw_count = scrolling ? static_cast<uint8_t>(vis + 1u) : vis;
        for (uint8_t i = 0; i < draw_count; ++i) {
            const suzu::BadgeId bid =
                badges.ids[static_cast<uint8_t>((base_slot + i) % badges.count)];
            const int16_t icon_v0 = static_cast<int16_t>(win_v0 + i * BADGE_PITCH - slide_px);
            for (int16_t gy = 0; gy < BADGE_H; ++gy) {
                for (int16_t gx = 0; gx < BADGE_W; ++gx) {
                    if (!suzu::badge_9x8_px(bid, gx, gy)) {
                        continue;
                    }
                    const int16_t v = static_cast<int16_t>(icon_v0 + gx);
                    if (v < win_v0 || v >= win_v1) {
                        continue;
                    }
                    // Align strictly to ProFont 12 cap-height (rows 2..9).
                    const int16_t row = static_cast<int16_t>(2 + gy);
                    if (lay.text_flip) {
                        px(d, lay, bx + 1 + row, 127 - v);
                    } else {
                        px(d, lay, bx + 14 - row, v);
                    }
                }
            }
        }
    }

    void draw_spine(Adafruit_SSD1306& d,
                    const Layout& lay,
                    const suzu::Core& core,
                    uint32_t now_ms,
                    bool quiet) const {
        const int16_t bx = lay.band_x();
        const suzu::ProgressView prog =
            (core.state() == suzu::State::Monitor && !core.overlay().active)
                ? suzu::read_progress(core)
                : suzu::ProgressView{};
        const suzu::BadgeList badges =
            (core.state() == suzu::State::Monitor && !core.overlay().active)
                ? suzu::read_badges(core)
                : suzu::BadgeList{};

        if (!core.has_host_name() && !prog.active && badges.count == 0u) {
            // Subtle 2x2 dot when idle without host name
            rect(d, lay, bx + 7, 3, 2, 2);
            return;
        }

        const int16_t text_span = badge_region_start(badges.count);
        const int16_t v_min = (badges.count > 0u) ? 2 : SPINE_PAD;
        const int16_t v_max = (badges.count > 0u)
                                  ? static_cast<int16_t>(text_span - 3)
                                  : static_cast<int16_t>(SPINE_PAD + SPINE_VIEW_PX - 1);
        const int16_t view_px = static_cast<int16_t>(v_max - v_min + 1);

        // Alternate spine text between host name and active progress label, giving
        // overflowing text enough time to finish one full scroll pass before toggling.
        char raw_text[suzu::MAX_VAL + 16] = {};
        const bool alternating = prog.active && core.has_host_name();
        if (!alternating) {
            spine_toggle_.active = false;
            spine_toggle_.show_prog = prog.active;
            spine_toggle_.switched_ms = now_ms;
        } else if (!spine_toggle_.active) {
            spine_toggle_.active = true;
            spine_toggle_.show_prog = true;
            spine_toggle_.switched_ms = now_ms;
        } else if (!quiet) {
            char cur_raw[suzu::MAX_VAL + 16] = {};
            if (spine_toggle_.show_prog) {
                format_progress_text(prog, cur_raw, sizeof(cur_raw));
            } else {
                std::snprintf(cur_raw, sizeof(cur_raw), "%s", core.host_name());
            }
            const int32_t cur_px =
                static_cast<int32_t>(sanitized_len(cur_raw)) * profont12::CHAR_W;
            const int32_t overflow_px = cur_px - view_px;
            uint32_t dwell_ms = SPINE_ALT_BASE_MS;
            if (overflow_px > 0) {
                const uint32_t needed = MARQUEE_ALT_HOLD_MS * 2u +
                                        static_cast<uint32_t>(overflow_px) * MARQUEE_STEP_MS;
                dwell_ms = (needed > dwell_ms) ? needed : dwell_ms;
                if (dwell_ms > SPINE_ALT_MAX_MS) {
                    dwell_ms = SPINE_ALT_MAX_MS;
                }
            }
            if (static_cast<uint32_t>(now_ms - spine_toggle_.switched_ms) >= dwell_ms) {
                spine_toggle_.show_prog = !spine_toggle_.show_prog;
                spine_toggle_.switched_ms = now_ms;
            }
        }

        const bool show_prog_text = prog.active && (!core.has_host_name() || spine_toggle_.show_prog);
        if (show_prog_text) {
            format_progress_text(prog, raw_text, sizeof(raw_text));
        } else if (core.has_host_name()) {
            std::snprintf(raw_text, sizeof(raw_text), "%s", core.host_name());
        }

        char buf[suzu::MAX_VAL + 16];
        const size_t len = sanitize_spine(raw_text, buf, sizeof(buf));
        if (len > 0 && view_px > 0) {
            const uint32_t hold_ms = alternating ? MARQUEE_ALT_HOLD_MS : MARQUEE_HOLD_MS;
            const int32_t offset_px = update_marquee(buf, len, view_px, now_ms, quiet, hold_ms);

            for (size_t i = 0; i < len; ++i) {
                const int32_t glyph_v =
                    static_cast<int32_t>(v_min) +
                    static_cast<int32_t>(i * profont12::CHAR_W) - offset_px;
                if (glyph_v + profont12::CHAR_W <= v_min) {
                    continue;
                }
                if (glyph_v > v_max) {
                    break;
                }
                const uint8_t ch = static_cast<uint8_t>(buf[i]);
                const uint8_t idx = (ch >= profont12::FIRST_CH && ch <= profont12::LAST_CH)
                                        ? static_cast<uint8_t>(ch - profont12::FIRST_CH)
                                        : static_cast<uint8_t>('?' - profont12::FIRST_CH);
                const size_t base = static_cast<size_t>(idx) * profont12::CHAR_H;
                for (int16_t row = 0; row < profont12::CHAR_H; ++row) {
                    const uint8_t bits = pgm_read_byte(&profont12::BITMAPS[base + row]);
                    if (bits == 0) {
                        continue;
                    }
                    for (int16_t col = 0; col < profont12::CHAR_W; ++col) {
                        if (bits & (0x80u >> col)) {
                            const int32_t v = glyph_v + col;
                            if (v < v_min || v > v_max) {
                                continue;
                            }
                            const int16_t vi = static_cast<int16_t>(v);
                            if (lay.text_flip) {
                                px(d, lay, bx + 1 + row, 127 - vi);
                            } else {
                                px(d, lay, bx + 14 - row, vi);
                            }
                        }
                    }
                }
            }
        }

        // Overlay the text portion of the yellow ribbon as an XOR progress bar,
        // keeping the trailing badge window visually calm and stable.
        if (prog.active && text_span > 4) {
            if (prog.has_pct) {
                int16_t fill =
                    static_cast<int16_t>((static_cast<int32_t>(prog.pct) * text_span) / 100);
                if (prog.pct > 0 && fill < 4) {
                    fill = 4;
                }
                xor_spine_span(d, lay, 0, fill);
            } else if (prog.waiting) {
                if (quiet) {
                    xor_spine_span(d, lay, 0, text_span < 12 ? text_span : 12);
                } else if ((now_ms % 1200u) < 650u) {
                    xor_spine_span(d, lay, 0, text_span);
                }
            } else {
                // Indeterminate running: smooth XOR pill along the text portion of the spine.
                const int16_t pill_w = (text_span >= 48) ? 24 : static_cast<int16_t>(text_span / 3);
                const int16_t span = static_cast<int16_t>(text_span - pill_w);
                int16_t pos = 0;
                if (!quiet && span > 0) {
                    const uint32_t step = (now_ms / 18u) % static_cast<uint32_t>(span * 2);
                    pos = (step <= static_cast<uint32_t>(span))
                              ? static_cast<int16_t>(step)
                              : static_cast<int16_t>(span * 2 - step);
                }
                xor_spine_span(d, lay, pos, static_cast<int16_t>(pos + pill_w));
            }
        }

        // Draw trailing pixel-perfect 9x8 badge window + 1px divider aligned to ProFont 12.
        draw_spine_badges(d, lay, badges, now_ms, quiet);
    }

    // --- Idle constellation ---

    static void draw_constellation(Adafruit_SSD1306& d,
                                   const Layout& lay,
                                   uint32_t now_ms,
                                   bool quiet) {
        const size_t phase = quiet ? 0u : static_cast<size_t>((now_ms / 2000u) % 6u);
        const int16_t u = lay.num_u();
        for (size_t i = 0; i < 6; ++i) {
            const int16_t sx = u + STARS[i][0];
            const int16_t sy = STARS[i][1];
            px(d, lay, sx, sy);
            if (i == phase) {
                px(d, lay, sx - 1, sy);
                px(d, lay, sx + 1, sy);
                px(d, lay, sx, sy - 1);
                px(d, lay, sx, sy + 1);
            }
        }
    }

    // --- Crisp 7-segment numerals: large (12x22) for <=3 rows, compact (10x16) for 4 rows ---

    static int16_t digit_width(char ch, bool compact) {
        if (compact) {
            return (ch == '1') ? 5 : 10;
        }
        return (ch == '1') ? 6 : 12;
    }

    static void draw_digit(Adafruit_SSD1306& d,
                           const Layout& lay,
                           int16_t x,
                           int16_t y,
                           char ch,
                           bool compact) {
        if (ch == '1') {
            if (compact) {
                rect(d, lay, x + 2, y, 2, 16);
                rect(d, lay, x + 0, y + 2, 2, 2);
            } else {
                rect(d, lay, x + 3, y, 2, 22);
                rect(d, lay, x + 1, y + 2, 2, 2);
            }
            return;
        }
        // Segment mask bits: 0=A, 1=B, 2=C, 3=D, 4=E, 5=F, 6=G
        uint8_t mask = 0;
        switch (ch) {
            case '0': mask = 0x3F; break;
            case '2': mask = 0x5B; break;
            case '3': mask = 0x4F; break;
            case '4': mask = 0x66; break;
            case '5': mask = 0x6D; break;
            case '6': mask = 0x7D; break;
            case '7': mask = 0x07; break;
            case '8': mask = 0x7F; break;
            case '9': mask = 0x6F; break;
            case '-': mask = 0x40; break;
            default: return;
        }
        if (compact) {
            if (mask & 0x01) rect(d, lay, x + 2, y + 0, 6, 2);   // A
            if (mask & 0x02) rect(d, lay, x + 8, y + 2, 2, 5);   // B
            if (mask & 0x04) rect(d, lay, x + 8, y + 9, 2, 5);   // C
            if (mask & 0x08) rect(d, lay, x + 2, y + 14, 6, 2);  // D
            if (mask & 0x10) rect(d, lay, x + 0, y + 9, 2, 5);   // E
            if (mask & 0x20) rect(d, lay, x + 0, y + 2, 2, 5);   // F
            if (mask & 0x40) rect(d, lay, x + 2, y + 7, 6, 2);   // G
        } else {
            if (mask & 0x01) rect(d, lay, x + 2, y + 0, 8, 2);   // A
            if (mask & 0x02) rect(d, lay, x + 10, y + 2, 2, 8);  // B
            if (mask & 0x04) rect(d, lay, x + 10, y + 12, 2, 8); // C
            if (mask & 0x08) rect(d, lay, x + 2, y + 20, 8, 2);  // D
            if (mask & 0x10) rect(d, lay, x + 0, y + 12, 2, 8);  // E
            if (mask & 0x20) rect(d, lay, x + 0, y + 2, 2, 8);   // F
            if (mask & 0x40) rect(d, lay, x + 2, y + 10, 8, 2);  // G
        }
    }

    static bool is_digit_char(char ch) {
        return (ch >= '0' && ch <= '9') || ch == '-';
    }

    static void draw_numeral(Adafruit_SSD1306& d,
                             const Layout& lay,
                             int16_t y,
                             const char* digits,
                             int16_t dx,
                             bool compact) {
        const size_t len = std::strlen(digits);
        if (len == 0 || len > 3) {
            centered(d, lay, y + (compact ? 4 : 6), digits, 1, dx);
            return;
        }
        int16_t total_w = 0;
        for (size_t i = 0; i < len; ++i) {
            if (!is_digit_char(digits[i])) {
                centered(d, lay, y + (compact ? 4 : 6), digits, 1, dx);
                return;
            }
            total_w += digit_width(digits[i], compact);
            if (i + 1 < len) {
                total_w += 2;
            }
        }
        if (total_w > 44) {
            centered(d, lay, y + (compact ? 4 : 6), digits, 1, dx);
            return;
        }
        int16_t x = lay.num_u() + (CANVAS_W - 4 - total_w) + dx;
        if (x < lay.num_u()) {
            x = lay.num_u();
        }
        for (size_t i = 0; i < len; ++i) {
            draw_digit(d, lay, x, y, digits[i], compact);
            x += digit_width(digits[i], compact) + 2;
        }
    }

    // --- Value parsing & monitor rows ---

    struct ParsedMetric {
        bool is_numeral;
        char numeral[8];
        bool has_pct;
        int16_t pct;
    };

    static ParsedMetric parse_metric(const char* raw) {
        ParsedMetric out{};
        if (raw == nullptr || raw[0] == '\0') {
            return out;
        }
        size_t i = 0;
        bool neg = false;
        if (raw[i] == '-') {
            neg = true;
            ++i;
        }
        if (raw[i] < '0' || raw[i] > '9') {
            return out;
        }
        uint32_t int_part = 0;
        size_t digits = 0;
        while (raw[i] >= '0' && raw[i] <= '9') {
            if (int_part < 10000u) {
                int_part = int_part * 10u + static_cast<uint32_t>(raw[i] - '0');
            }
            ++digits;
            ++i;
        }
        if (raw[i] == '.' && raw[i + 1] >= '0' && raw[i + 1] <= '9') {
            if (raw[i + 1] >= '5') {
                ++int_part;
            }
            ++i;
            while (raw[i] >= '0' && raw[i] <= '9') {
                ++i;
            }
        }
        if (raw[i] == '%') {
            ++i;
        }
        if (raw[i] != '\0' || digits == 0) {
            return out;
        }

        const int32_t signed_val = neg ? -static_cast<int32_t>(int_part)
                                     : static_cast<int32_t>(int_part);
        if (signed_val >= -99 && signed_val <= 999) {
            std::snprintf(out.numeral, sizeof(out.numeral), "%ld",
                          static_cast<long>(signed_val));
            out.is_numeral = true;
        }
        if (!neg && int_part <= 100u) {
            out.has_pct = true;
            out.pct = static_cast<int16_t>(int_part);
        }
        return out;
    }

    static const char* sys_label(const char* key) {
        const char* dot = std::strrchr(key, '.');
        const char* leaf = (dot != nullptr && dot[1] != '\0') ? (dot + 1) : key;
        if (std::strcmp(leaf, "memory") == 0) {
            return "mem";
        }
        return leaf;
    }

    static void draw_monitor(Adafruit_SSD1306& d,
                             const Layout& lay,
                             const suzu::Core& core,
                             uint32_t now_ms,
                             bool quiet) {
        // Subtle +-1px pixel-orbit every 60s (paused in quiet mode)
        const size_t orbit_step = quiet ? 0u : static_cast<size_t>((now_ms / 60000u) % 4u);
        const int16_t dx = ORBIT_DX[orbit_step];
        const int16_t dy = ORBIT_DY[orbit_step];

        // Collect up to 3 sys.* rows in canonical priority order, then any remaining sys.*
        static const char* const CANONICAL_KEYS[4] = {
            "sys.cpu", "sys.mem", "sys.disk", "sys.gpu",
        };
        struct Row {
            const char* key;
            const char* val;
        };
        Row rows[MAX_SYS_ROWS]{};
        size_t row_count = 0;

        for (size_t i = 0; i < 4 && row_count < MAX_SYS_ROWS; ++i) {
            const char* v = core.get(CANONICAL_KEYS[i]);
            if (v != nullptr && v[0] != '\0') {
                rows[row_count++] = Row{CANONICAL_KEYS[i], v};
            }
        }
        for (size_t i = 0; i < core.entry_count() && row_count < MAX_SYS_ROWS; ++i) {
            const suzu::Entry* e = core.entry(i);
            if (e == nullptr || std::strncmp(e->key, "sys.", 4) != 0 ||
                std::strcmp(e->key, "sys.hot") == 0 || e->val[0] == '\0') {
                continue;
            }
            bool already = false;
            for (size_t r = 0; r < row_count; ++r) {
                if (std::strcmp(rows[r].key, e->key) == 0) {
                    already = true;
                    break;
                }
            }
            if (!already) {
                rows[row_count++] = Row{e->key, e->val};
            }
        }

        // Adaptive blue-area layout (progress lives in the yellow XOR ribbon so
        // all 4 sys.* metrics always keep full real estate):
        // - 4 sys.* metrics (e.g. CPU/MEM/DISK/GPU): compact 4 rows (32 px each, 10x16 digits).
        // - <=3 rows (e.g. headless server without GPU): airy 3 rows (42 px each, 12x22 digits).
        const bool compact = (row_count == 4);
        const int16_t row_h = compact ? 32 : 42;
        const int16_t num_off = compact ? 11 : 13;

        const char* hot_csv = core.get("sys.hot");
        const bool blink_off = suzu::hot_blink_hidden(now_ms, quiet);

        for (size_t i = 0; i < row_count; ++i) {
            const int16_t y = static_cast<int16_t>(i) * row_h;
            char lbl[12];
            const size_t lbl_len = sanitize_text(sys_label(rows[i].key), lbl, sizeof(lbl));
            text_at(d, lay, lay.num_u() + 4 + dx, y + 3 + dy, lbl, lbl_len, 1);

            if (suzu::is_hot_metric(hot_csv, rows[i].key) && blink_off) {
                continue;
            }

            const ParsedMetric pm = parse_metric(rows[i].val);
            if (pm.is_numeral) {
                draw_numeral(d, lay, y + num_off + dy, pm.numeral, dx, compact);
            } else {
                char vbuf[12];
                const size_t vlen = sanitize_text(rows[i].val, vbuf, sizeof(vbuf));
                const int16_t vw = static_cast<int16_t>(vlen > 0 ? (vlen * 4 - 1) : 0);
                int16_t vx = lay.num_u() + (CANVAS_W - 4 - vw) + dx;
                if (vx < lay.num_u()) vx = lay.num_u();
                text_at(d, lay, vx, y + (compact ? 14 : 18) + dy, vbuf, vlen, 1);
            }
        }
    }

    // --- Timed overlay ---

    static const char* level_header(suzu::Level lvl) {
        switch (lvl) {
            case suzu::Level::Info: return "INFO";
            case suzu::Level::Ok: return "DONE";
            case suzu::Level::Warn: return "WARN";
            case suzu::Level::Error: return "ERROR";
        }
        return "INFO";
    }

    static void draw_overlay(Adafruit_SSD1306& d,
                             const Layout& lay,
                             const suzu::Overlay& ov) {
        centered(d, lay, 12, level_header(ov.level));
        const int16_t cx = lay.num_u() + 24;

        if (ov.level == suzu::Level::Warn || ov.level == suzu::Level::Error) {
            line(d, lay, cx, 26, cx - 12, 45);
            line(d, lay, cx - 12, 45, cx + 12, 45);
            line(d, lay, cx + 12, 45, cx, 26);
            rect(d, lay, cx, 33, 1, 6);
            px(d, lay, cx, 42);
        } else if (ov.level == suzu::Level::Ok) {
            line(d, lay, cx - 9, 36, cx - 3, 42);
            line(d, lay, cx - 3, 42, cx + 11, 27);
            line(d, lay, cx - 9, 37, cx - 3, 43);
            line(d, lay, cx - 3, 43, cx + 11, 28);
        } else {
            // Open brackets for info
            line(d, lay, cx - 10, 28, cx - 6, 28);
            line(d, lay, cx - 10, 28, cx - 10, 43);
            line(d, lay, cx - 10, 43, cx - 6, 43);
            line(d, lay, cx + 10, 28, cx + 6, 28);
            line(d, lay, cx + 10, 28, cx + 10, 43);
            line(d, lay, cx + 10, 43, cx + 6, 43);
            px(d, lay, cx, 31);
            rect(d, lay, cx, 34, 1, 5);
        }

        const bool has_text = (ov.text[0] != '\0');
        if (has_text && ov.key[0] != '\0') {
            centered(d, lay, 51, ov.key, 1);
        }

        const char* raw_msg = has_text ? ov.text : ov.key;
        char msg[suzu::MAX_VAL + 1];
        const size_t msg_len = sanitize_text(raw_msg, msg, sizeof(msg));
        if (msg_len == 0) {
            return;
        }

        // Choose scale 2 when short words fit cleanly
        bool fits_s2 = (msg_len <= 18);
        if (fits_s2) {
            size_t word_len = 0;
            for (size_t i = 0; i <= msg_len; ++i) {
                if (i == msg_len || msg[i] == ' ') {
                    if (word_len > 6) {
                        fits_s2 = false;
                        break;
                    }
                    word_len = 0;
                } else {
                    ++word_len;
                }
            }
        }

        const int16_t scale = fits_s2 ? 2 : 1;
        const size_t limit = fits_s2 ? 6u : 11u;
        const int16_t step_y = fits_s2 ? 12 : 9;

        int16_t y = (has_text && ov.key[0] != '\0') ? 62 : 56;
        size_t pos = 0;
        while (pos < msg_len && y <= 118) {
            while (pos < msg_len && msg[pos] == ' ') {
                ++pos;
            }
            if (pos >= msg_len) {
                break;
            }
            const size_t rem = msg_len - pos;
            size_t take = (rem <= limit) ? rem : limit;
            if (rem > limit) {
                size_t sp = take;
                while (sp > 0 && msg[pos + sp] != ' ') {
                    --sp;
                }
                if (sp > 0) {
                    take = sp;
                }
            }
            const int16_t w = static_cast<int16_t>((take * 4 - 1) * scale);
            int16_t pad = (CANVAS_W - w) / 2;
            if (pad < 0) pad = 0;
            text_at(d, lay, lay.num_u() + pad, y, msg + pos, take, scale);
            pos += take;
            y += step_y;
        }
    }

    // --- Identify ---

    static void draw_identify(Adafruit_SSD1306& d,
                              const Layout& lay,
                              const char* chip_id,
                              uint32_t now_ms) {
        const int16_t u = lay.num_u();
        const bool bold = ((now_ms / 250u) % 2u) == 0u;
        const int16_t bw = bold ? 3 : 1;
        rect(d, lay, u, 0, CANVAS_W, bw);
        rect(d, lay, u, 128 - bw, CANVAS_W, bw);
        rect(d, lay, u, 0, bw, 128);
        rect(d, lay, u + CANVAS_W - bw, 0, bw, 128);

        centered(d, lay, 36, "SUZU", 2);
        centered(d, lay, 60, "IDENTIFY", 1);

        const char* suffix = chip_id;
        if (chip_id != nullptr) {
            const char* dash = std::strchr(chip_id, '-');
            if (dash != nullptr && dash[1] != '\0') {
                suffix = dash + 1;
            }
        }
        centered(d, lay, 74, suffix != nullptr ? suffix : "", 1);
    }
};

} // namespace suzu::fw
