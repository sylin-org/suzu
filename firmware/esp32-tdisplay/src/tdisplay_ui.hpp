#pragma once

#include <Arduino.h>
#include <Adafruit_GFX.h>
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "profont12.hpp"
#include "profont15.hpp"
#include "profont22.hpp"
#include "suzu_core.hpp"

namespace suzu::tdisplay {

inline constexpr size_t HISTORY_LEN = 48;

/// Fixed-size in-RAM ring buffer of recent sys.{cpu,mem,disk,gpu} percentages.
struct MetricHistory {
    static constexpr size_t SERIES = 4; // 0=cpu, 1=mem, 2=disk, 3=gpu
    uint8_t samples[SERIES][HISTORY_LEN] = {};
    uint8_t count[SERIES] = {};
    uint8_t head[SERIES] = {};
    uint32_t last_sample_ms = 0;

    void clear() {
        for (size_t s = 0; s < SERIES; ++s) {
            count[s] = 0;
            head[s] = 0;
        }
        last_sample_ms = 0;
    }

    void push(size_t series, uint8_t pct) {
        if (series >= SERIES) {
            return;
        }
        samples[series][head[series]] = pct > 100u ? 100u : pct;
        head[series] = static_cast<uint8_t>((head[series] + 1u) % HISTORY_LEN);
        if (count[series] < HISTORY_LEN) {
            ++count[series];
        }
    }

    /// Read sample i in chronological order (0 = oldest, count[series]-1 = newest).
    uint8_t at(size_t series, size_t i) const {
        if (series >= SERIES || i >= count[series]) {
            return 0;
        }
        const size_t start = (count[series] < HISTORY_LEN)
                                 ? 0u
                                 : static_cast<size_t>(head[series]);
        return samples[series][(start + i) % HISTORY_LEN];
    }
};

namespace ui {

constexpr uint16_t rgb565(uint8_t r, uint8_t g, uint8_t b) {
    return static_cast<uint16_t>(((r & 0xF8u) << 8) | ((g & 0xFCu) << 3) | (b >> 3));
}

// Deep midnight palette
inline constexpr uint16_t COL_BG      = rgb565(0x08, 0x0C, 0x18);
inline constexpr uint16_t COL_BG_LOW  = rgb565(0x0C, 0x14, 0x28);
inline constexpr uint16_t COL_CARD    = rgb565(0x0E, 0x15, 0x26);
inline constexpr uint16_t COL_BORDER  = rgb565(0x1B, 0x29, 0x40);
inline constexpr uint16_t COL_TEXT    = rgb565(0xEA, 0xEC, 0xE4);
inline constexpr uint16_t COL_MUTED   = rgb565(0x74, 0x94, 0xA4);
inline constexpr uint16_t COL_TEAL    = rgb565(0x48, 0xC0, 0xB0);
inline constexpr uint16_t COL_GOLD    = rgb565(0xE8, 0xB8, 0x68);
inline constexpr uint16_t COL_WARN    = rgb565(0xF8, 0xA8, 0x48);
inline constexpr uint16_t COL_CRIT    = rgb565(0xF0, 0x58, 0x50);
inline constexpr uint16_t COL_INFO    = rgb565(0x78, 0xAF, 0xF0);
inline constexpr uint16_t COL_AUR_HI  = rgb565(0x60, 0xE0, 0xC8);
inline constexpr uint16_t COL_AUR_LO  = rgb565(0x38, 0x70, 0xB8);
inline constexpr uint16_t COL_TRACK   = rgb565(0x16, 0x22, 0x36);
inline constexpr uint16_t COL_HOT_BG  = rgb565(0x00, 0x00, 0x00);
inline constexpr uint16_t COL_HOT_FG  = rgb565(0xFF, 0x8C, 0x1A);

// Fast integer RGB565 linear interpolation (alpha in 0..255).
inline uint16_t blend565(uint16_t bg, uint16_t fg, uint8_t alpha) {
    if (alpha == 0) {
        return bg;
    }
    if (alpha == 255) {
        return fg;
    }
    const uint32_t inv = 255u - alpha;
    const uint32_t bg_r = (bg >> 11) & 0x1Fu;
    const uint32_t bg_g = (bg >> 5) & 0x3Fu;
    const uint32_t bg_b = bg & 0x1Fu;

    const uint32_t fg_r = (fg >> 11) & 0x1Fu;
    const uint32_t fg_g = (fg >> 5) & 0x3Fu;
    const uint32_t fg_b = fg & 0x1Fu;

    const uint32_t r = (bg_r * inv + fg_r * alpha + 127u) / 255u;
    const uint32_t g = (bg_g * inv + fg_g * alpha + 127u) / 255u;
    const uint32_t b = (bg_b * inv + fg_b * alpha + 127u) / 255u;
    return static_cast<uint16_t>((r << 11) | (g << 5) | b);
}

constexpr int8_t sin_approx_q(uint8_t idx) {
    const uint8_t half = idx & 0x7Fu;
    const uint32_t p = static_cast<uint32_t>(half) * (128u - half);
    const uint32_t num = 4u * 127u * p;
    const uint32_t den = 20480u - p;
    const int32_t mag = static_cast<int32_t>((num + den / 2u) / den);
    return (idx & 0x80u) ? static_cast<int8_t>(-mag) : static_cast<int8_t>(mag);
}

constexpr std::array<int8_t, 256> make_sin_lut() {
    std::array<int8_t, 256> lut{};
    for (size_t i = 0; i < 256; ++i) {
        lut[i] = sin_approx_q(static_cast<uint8_t>(i));
    }
    return lut;
}

inline constexpr auto SIN_LUT = make_sin_lut();

inline int32_t sin_i(uint32_t phase) {
    return SIN_LUT[phase & 0xFFu];
}

inline char to_upper_ascii(char ch) {
    return (ch >= 'a' && ch <= 'z') ? static_cast<char>(ch - 'a' + 'A') : ch;
}

struct BitmapFont {
    uint8_t char_w;
    uint8_t char_h;
    uint8_t first_ch;
    uint8_t last_ch;
    const uint8_t* bitmaps8;
    const uint16_t* bitmaps16;
};

inline constexpr BitmapFont PF12{
    suzu::fonts::pf12::CHAR_W,
    suzu::fonts::pf12::CHAR_H,
    suzu::fonts::pf12::FIRST_CH,
    suzu::fonts::pf12::LAST_CH,
    suzu::fonts::pf12::BITMAPS,
    nullptr,
};

inline constexpr BitmapFont PF15{
    suzu::fonts::pf15::CHAR_W,
    suzu::fonts::pf15::CHAR_H,
    suzu::fonts::pf15::FIRST_CH,
    suzu::fonts::pf15::LAST_CH,
    suzu::fonts::pf15::BITMAPS,
    nullptr,
};

inline constexpr BitmapFont PF22{
    suzu::fonts::pf22::CHAR_W,
    suzu::fonts::pf22::CHAR_H,
    suzu::fonts::pf22::FIRST_CH,
    suzu::fonts::pf22::LAST_CH,
    nullptr,
    suzu::fonts::pf22::BITMAPS,
};

inline void draw_char(GFXcanvas16& canvas,
                      const BitmapFont& font,
                      int16_t x,
                      int16_t y,
                      char ch,
                      uint16_t color,
                      bool uppercase) {
    if (uppercase) {
        ch = to_upper_ascii(ch);
    }
    const uint8_t uch = static_cast<uint8_t>(ch);
    if (uch < font.first_ch || uch > font.last_ch) {
        ch = (uch < 32u) ? ' ' : '?';
    }
    const size_t glyph_idx = static_cast<size_t>(static_cast<uint8_t>(ch) - font.first_ch);
    const size_t base = glyph_idx * font.char_h;

    for (uint8_t row = 0; row < font.char_h; ++row) {
        if (font.bitmaps16 != nullptr) {
            const uint16_t bits = pgm_read_word(&font.bitmaps16[base + row]);
            for (uint8_t col = 0; col < font.char_w; ++col) {
                if ((bits & static_cast<uint16_t>(0x8000u >> col)) != 0u) {
                    canvas.drawPixel(x + col, y + row, color);
                }
            }
        } else {
            const uint8_t bits = pgm_read_byte(&font.bitmaps8[base + row]);
            for (uint8_t col = 0; col < font.char_w; ++col) {
                if ((bits & static_cast<uint8_t>(0x80u >> col)) != 0u) {
                    canvas.drawPixel(x + col, y + row, color);
                }
            }
        }
    }
}

inline void draw_char_clipped(GFXcanvas16& canvas,
                              const BitmapFont& font,
                              int16_t x,
                              int16_t y,
                              char ch,
                              uint16_t color,
                              bool uppercase,
                              int16_t clip_x0,
                              int16_t clip_x1) {
    if (x + font.char_w <= clip_x0 || x >= clip_x1) {
        return;
    }
    if (uppercase) {
        ch = to_upper_ascii(ch);
    }
    const uint8_t uch = static_cast<uint8_t>(ch);
    if (uch < font.first_ch || uch > font.last_ch) {
        ch = (uch < 32u) ? ' ' : '?';
    }
    const size_t glyph_idx = static_cast<size_t>(static_cast<uint8_t>(ch) - font.first_ch);
    const size_t base = glyph_idx * font.char_h;

    for (uint8_t row = 0; row < font.char_h; ++row) {
        if (font.bitmaps16 != nullptr) {
            const uint16_t bits = pgm_read_word(&font.bitmaps16[base + row]);
            for (uint8_t col = 0; col < font.char_w; ++col) {
                const int16_t px = static_cast<int16_t>(x + col);
                if (px >= clip_x0 && px < clip_x1 &&
                    (bits & static_cast<uint16_t>(0x8000u >> col)) != 0u) {
                    canvas.drawPixel(px, y + row, color);
                }
            }
        } else {
            const uint8_t bits = pgm_read_byte(&font.bitmaps8[base + row]);
            for (uint8_t col = 0; col < font.char_w; ++col) {
                const int16_t px = static_cast<int16_t>(x + col);
                if (px >= clip_x0 && px < clip_x1 &&
                    (bits & static_cast<uint8_t>(0x80u >> col)) != 0u) {
                    canvas.drawPixel(px, y + row, color);
                }
            }
        }
    }
}

inline void draw_text_clipped(GFXcanvas16& canvas,
                              const BitmapFont& font,
                              int16_t x,
                              int16_t y,
                              const char* text,
                              uint16_t color,
                              bool uppercase,
                              int16_t clip_x0,
                              int16_t clip_x1) {
    if (text == nullptr) {
        return;
    }
    int16_t cursor_x = x;
    for (size_t i = 0; text[i] != '\0'; ++i) {
        if (cursor_x >= clip_x1) {
            break;
        }
        draw_char_clipped(canvas, font, cursor_x, y, text[i], color, uppercase, clip_x0, clip_x1);
        cursor_x = static_cast<int16_t>(cursor_x + font.char_w);
    }
}

inline void draw_text(GFXcanvas16& canvas,
                      const BitmapFont& font,
                      int16_t x,
                      int16_t y,
                      const char* text,
                      uint16_t color,
                      bool uppercase = false,
                      int16_t max_chars = -1) {
    if (text == nullptr) {
        return;
    }
    int16_t cursor_x = x;
    int16_t count = 0;
    for (size_t i = 0; text[i] != '\0'; ++i) {
        if (max_chars >= 0 && count >= max_chars) {
            break;
        }
        draw_char(canvas, font, cursor_x, y, text[i], color, uppercase);
        cursor_x = static_cast<int16_t>(cursor_x + font.char_w);
        ++count;
    }
}

inline void draw_wrapped_text(GFXcanvas16& canvas,
                              const BitmapFont& font,
                              int16_t x,
                              int16_t y,
                              const char* text,
                              uint16_t color,
                              int16_t max_cols,
                              int16_t max_lines,
                              int16_t line_h) {
    if (text == nullptr || max_cols <= 0 || max_lines <= 0) {
        return;
    }
    const size_t total = std::strlen(text);
    size_t pos = 0;
    int16_t line = 0;

    while (pos < total && line < max_lines) {
        while (pos < total && text[pos] == ' ') {
            ++pos;
        }
        if (pos >= total) {
            break;
        }
        const size_t remaining = total - pos;
        size_t take = remaining < static_cast<size_t>(max_cols)
                          ? remaining
                          : static_cast<size_t>(max_cols);

        if (remaining > static_cast<size_t>(max_cols)) {
            size_t last_space = take;
            while (last_space > 0 && text[pos + last_space] != ' ') {
                --last_space;
            }
            if (last_space > 0) {
                take = last_space;
            }
        }

        int16_t cx = x;
        for (size_t i = 0; i < take; ++i) {
            draw_char(canvas, font, cx, static_cast<int16_t>(y + line * line_h),
                      text[pos + i], color, false);
            cx = static_cast<int16_t>(cx + font.char_w);
        }
        pos += take;
        ++line;
    }
}

inline bool parse_percent(const char* val, uint8_t& out_pct) {
    if (val == nullptr) {
        return false;
    }
    size_t i = 0;
    while (val[i] == ' ') {
        ++i;
    }
    if (val[i] < '0' || val[i] > '9') {
        return false;
    }
    uint32_t whole = 0;
    while (val[i] >= '0' && val[i] <= '9') {
        if (whole < 1000u) {
            whole = whole * 10u + static_cast<uint32_t>(val[i] - '0');
        }
        ++i;
    }
    if (val[i] == '.' && val[i + 1] >= '5' && val[i + 1] <= '9') {
        ++whole;
    }
    out_pct = whole > 100u ? static_cast<uint8_t>(100) : static_cast<uint8_t>(whole);
    return true;
}

inline uint16_t metric_color(uint8_t pct) {
    if (pct >= 90u) {
        return COL_CRIT;
    }
    if (pct >= 75u) {
        return COL_WARN;
    }
    return COL_TEXT;
}

inline uint16_t accent_for_percent(uint8_t pct) {
    if (pct >= 90u) {
        return COL_CRIT;
    }
    if (pct >= 75u) {
        return COL_WARN;
    }
    return COL_TEAL;
}

struct MetricItem {
    size_t series;
    const char* label;
    const char* raw;
    uint8_t pct;
    bool has_pct;
    bool hot;
};

inline bool has_hot_metrics(const suzu::Core& core) {
    const char* hot = core.get("sys.hot");
    return hot != nullptr && hot[0] != '\0';
}

inline size_t collect_metrics(const suzu::Core& core, MetricItem (&items)[4]) {
    struct KeySpec {
        size_t series;
        const char* key;
        const char* label;
    };
    static constexpr KeySpec SPECS[4] = {
        {0, "sys.cpu", "CPU"},
        {1, "sys.mem", "MEM"},
        {2, "sys.disk", "DISK"},
        {3, "sys.gpu", "GPU"},
    };
    const char* hot_csv = core.get("sys.hot");
    size_t count = 0;
    for (const auto& spec : SPECS) {
        const char* val = core.get(spec.key);
        if (val != nullptr && val[0] != '\0') {
            uint8_t pct = 0;
            const bool ok = parse_percent(val, pct);
            const bool hot = suzu::is_hot_metric(hot_csv, spec.key);
            items[count++] = MetricItem{spec.series, spec.label, val, pct, ok, hot};
        }
    }
    return count;
}

struct Star {
    uint8_t fx; // 0..255 fractional X
    uint8_t fy; // 0..255 fractional Y
    uint8_t phase;
    uint8_t speed;
};

inline constexpr Star STARS[] = {
    {19, 23, 10, 2},   {50, 55, 72, 3},   {88, 30, 140, 2},  {127, 65, 200, 1},
    {164, 27, 35, 3},  {204, 51, 95, 2},  {238, 34, 165, 2}, {33, 98, 210, 1},
    {72, 83, 48, 3},   {112, 110, 120, 2},{148, 78, 185, 3}, {187, 102, 25, 1},
    {224, 89, 88, 2},  {15, 148, 152, 2}, {98, 140, 230, 1}, {173, 150, 64, 3},
    {218, 136, 110, 2},{244, 163, 192, 1},
};

inline constexpr int16_t BADGE_ICON_SIZE = 12;
inline constexpr int16_t BADGE_ICON_GAP = 2;
inline constexpr int16_t BADGE_ICON_PITCH = BADGE_ICON_SIZE + BADGE_ICON_GAP; // 14 px
inline constexpr uint32_t BADGE_HOLD_MS = 3000u;
inline constexpr uint32_t BADGE_STEP_MS = 35u;

inline uint8_t header_badge_max_vis(int16_t width, bool has_right_pill) {
    if (width >= 200) {
        return has_right_pill ? 3u : 4u;
    }
    return has_right_pill ? 1u : 2u;
}

inline int16_t header_badge_reserved_px(int16_t width, uint8_t badge_count, bool has_right_pill) {
    if (badge_count == 0u) {
        return 0;
    }
    const uint8_t max_vis = header_badge_max_vis(width, has_right_pill);
    const uint8_t vis = badge_count > max_vis ? max_vis : badge_count;
    // 1 px divider + 4 px left/right breathing room + icons
    return static_cast<int16_t>(vis * BADGE_ICON_SIZE + (vis - 1u) * BADGE_ICON_GAP + 8);
}

inline int16_t header_text_view_px(int16_t width, bool has_right_badge, uint8_t badge_count = 0u) {
    const int16_t margin_x = (width >= 200) ? 10 : 6;
    const int16_t right_pill_w = has_right_badge ? (5 * suzu::fonts::pf12::CHAR_W + 6) : 0;
    const int16_t icons_w = header_badge_reserved_px(width, badge_count, has_right_badge);
    const int16_t avail = static_cast<int16_t>(width - margin_x * 2 - right_pill_w - icons_w);
    return avail > 16 ? avail : 16;
}

inline int16_t header_text_pixel_width(const char* text) {
    if (text == nullptr || text[0] == '\0') {
        return 0;
    }
    const size_t len = std::strlen(text);
    // Subtract 1 px for ProFont 15's trailing inter-character blank column.
    return static_cast<int16_t>(len * suzu::fonts::pf15::CHAR_W - 1u);
}

inline constexpr uint32_t HEADER_ALT_HOLD_MS = 1200u;
inline constexpr uint32_t HEADER_ALT_BASE_MS = 3500u;
inline constexpr uint32_t HEADER_ALT_MAX_MS = 12000u;

inline int16_t header_scroll_px(const char* text,
                                int16_t view_px,
                                uint32_t now_ms,
                                bool quiet,
                                uint32_t hold_ms = BADGE_HOLD_MS) {
    static char last_text[suzu::MAX_VAL + 1] = {};
    static uint32_t start_ms = 0u;

    const char* cur = (text != nullptr) ? text : "";
    if (std::strcmp(last_text, cur) != 0) {
        std::strncpy(last_text, cur, sizeof(last_text) - 1u);
        last_text[sizeof(last_text) - 1u] = '\0';
        start_ms = now_ms;
    }

    const int16_t total_px = header_text_pixel_width(cur);
    const int16_t max_px = static_cast<int16_t>(total_px - view_px);
    if (max_px <= 0 || quiet) {
        return 0;
    }

    // Smooth 1-px ping-pong glide at the exact same speed as the badge carousel.
    const uint32_t glide_ms = static_cast<uint32_t>(max_px) * BADGE_STEP_MS;
    const uint32_t half_cycle = hold_ms + glide_ms;
    const uint32_t full_cycle = half_cycle * 2u;
    const uint32_t phase = static_cast<uint32_t>(now_ms - start_ms) % full_cycle;

    if (phase < hold_ms) {
        return 0;
    }
    if (phase < half_cycle) {
        return static_cast<int16_t>((phase - hold_ms) / BADGE_STEP_MS);
    }
    const uint32_t back = phase - half_cycle;
    if (back < hold_ms) {
        return max_px;
    }
    return static_cast<int16_t>(max_px - static_cast<int16_t>((back - hold_ms) / BADGE_STEP_MS));
}

inline void draw_badge_12x12_clipped(GFXcanvas16& canvas,
                                     int16_t x0,
                                     int16_t y0,
                                     suzu::BadgeId id,
                                     int16_t clip_x0,
                                     int16_t clip_x1) {
    uint16_t* buf = canvas.getBuffer();
    if (buf == nullptr) {
        return;
    }
    const int16_t cw = canvas.width();
    const int16_t ch = canvas.height();
    const uint16_t fg = suzu::BADGE_RGB565[static_cast<uint8_t>(id)];
    for (int16_t gy = 0; gy < BADGE_ICON_SIZE; ++gy) {
        const int16_t py = static_cast<int16_t>(y0 + gy);
        if (py < 0 || py >= ch) {
            continue;
        }
        for (int16_t gx = 0; gx < BADGE_ICON_SIZE; ++gx) {
            const int16_t px = static_cast<int16_t>(x0 + gx);
            if (px < clip_x0 || px >= clip_x1 || px < 0 || px >= cw) {
                continue;
            }
            const uint8_t alpha = suzu::badge_12x12_alpha(id, gx, gy);
            if (alpha == 0u) {
                continue;
            }
            const size_t idx = static_cast<size_t>(py) * static_cast<size_t>(cw) + static_cast<size_t>(px);
            buf[idx] = (alpha == 255u) ? fg : blend565(buf[idx], fg, alpha);
        }
    }
}

inline void render_header_badges(GFXcanvas16& canvas,
                                 const suzu::BadgeList& badges,
                                 int16_t right_edge_x,
                                 uint8_t max_vis,
                                 uint32_t now_ms,
                                 bool quiet) {
    if (badges.count == 0u || max_vis == 0u) {
        return;
    }
    const uint8_t vis = badges.count > max_vis ? max_vis : badges.count;
    const int16_t win_w = static_cast<int16_t>(vis * BADGE_ICON_SIZE + (vis - 1u) * BADGE_ICON_GAP);
    const int16_t win_x1 = right_edge_x;
    const int16_t win_x0 = static_cast<int16_t>(win_x1 - win_w);
    const int16_t div_x = static_cast<int16_t>(win_x0 - 4);
    if (div_x > 16) {
        // Match ProFont 15's exact 9 px cap-height (y = 7..15 when drawn at y = 4).
        canvas.drawFastVLine(div_x, 7, 9, COL_BORDER);
    }

    uint8_t base_slot = 0u;
    int16_t slide_px = 0;
    const bool scrolling = (badges.count > max_vis) && !quiet;
    if (scrolling) {
        const uint32_t cycle = BADGE_HOLD_MS + BADGE_ICON_PITCH * BADGE_STEP_MS;
        const uint32_t step_idx = now_ms / cycle;
        const uint32_t rem = now_ms % cycle;
        base_slot = static_cast<uint8_t>(step_idx % badges.count);
        if (rem >= BADGE_HOLD_MS) {
            slide_px = static_cast<int16_t>((rem - BADGE_HOLD_MS) / BADGE_STEP_MS);
            if (slide_px >= BADGE_ICON_PITCH) {
                slide_px = BADGE_ICON_PITCH - 1;
            }
        }
    }

    const uint8_t draw_count = scrolling ? static_cast<uint8_t>(vis + 1u) : vis;
    for (uint8_t i = 0; i < draw_count; ++i) {
        const suzu::BadgeId bid =
            badges.ids[static_cast<uint8_t>((base_slot + i) % badges.count)];
        const int16_t ix = static_cast<int16_t>(win_x0 + i * BADGE_ICON_PITCH - slide_px);
        // Draw at y = 5 so inked artwork sits flush on ProFont 15 cap-height (y = 7..15).
        draw_badge_12x12_clipped(canvas, ix, 5, bid, win_x0, win_x1);
    }
}

inline void render_header(GFXcanvas16& canvas,
                          const suzu::Core& core,
                          const char* chip_id,
                          uint32_t now_ms) {
    const int16_t w = canvas.width();
    const bool quiet = core.quiet();
    const int16_t margin_x = (w >= 200) ? 10 : 6;

    const suzu::ProgressView prog =
        (core.state() == suzu::State::Monitor && !core.overlay().active)
            ? suzu::read_progress(core)
            : suzu::ProgressView{};

    canvas.fillRect(0, 0, w, 24, COL_BG);

    // Progress bar integrated directly into the 24 px top header (zero card height lost).
    char badge[8] = {};
    uint16_t badge_col = COL_MUTED;
    if (prog.active) {
        const uint16_t tint = prog.waiting ? COL_HOT_FG : COL_TEAL;
        if (prog.has_pct) {
            int16_t fill_w = static_cast<int16_t>((static_cast<int32_t>(w) * prog.pct) / 100);
            if (prog.pct > 0 && fill_w < 4) {
                fill_w = 4;
            }
            const uint16_t fill_bg = blend565(COL_BG, tint, quiet ? 42 : 76);
            if (fill_w > 0) {
                canvas.fillRect(0, 0, fill_w, 22, fill_bg);
            }
            canvas.fillRect(0, 22, w, 2, COL_TRACK);
            if (fill_w > 0) {
                canvas.fillRect(0, 22, fill_w, 2, tint);
            }
            std::snprintf(badge, sizeof(badge), "%u%%", static_cast<unsigned>(prog.pct));
            badge_col = tint;
        } else if (prog.waiting) {
            uint8_t alpha = 48;
            if (!quiet) {
                const int32_t s = sin_i((now_ms / 10u) & 0xFFu);
                alpha = static_cast<uint8_t>(42 + ((s + 127) * 44) / 254);
            }
            canvas.fillRect(0, 0, w, 22, blend565(COL_BG, COL_HOT_FG, alpha));
            canvas.fillRect(0, 22, w, 2, COL_HOT_FG);
            std::snprintf(badge, sizeof(badge), "WAIT");
            badge_col = COL_HOT_FG;
        } else {
            // Indeterminate running: smooth glowing comet along the 2 px bottom rail.
            const int16_t comet_w = (w >= 200) ? 44 : 28;
            const int16_t span = static_cast<int16_t>(std::max<int16_t>(1, w - comet_w));
            int16_t cx = 0;
            if (!quiet) {
                const uint32_t step = (now_ms / 12u) % static_cast<uint32_t>(span * 2);
                cx = (step <= static_cast<uint32_t>(span))
                         ? static_cast<int16_t>(step)
                         : static_cast<int16_t>(span * 2 - step);
            }
            canvas.fillRect(cx, 0, comet_w, 22, blend565(COL_BG, COL_TEAL, 36));
            canvas.fillRect(0, 22, w, 2, COL_TRACK);
            canvas.fillRect(cx, 22, comet_w, 2, COL_TEAL);
            if (quiet) {
                std::snprintf(badge, sizeof(badge), "QUIET");
            }
        }
    } else {
        if (quiet) {
            std::snprintf(badge, sizeof(badge), "QUIET");
        }
        canvas.drawFastHLine(0, 23, w, COL_BORDER);
        const int16_t teal_w = (w >= 200) ? 24 : 18;
        const int16_t gold_w = (w >= 200) ? 12 : 9;
        canvas.drawFastHLine(margin_x, 23, teal_w, COL_TEAL);
        canvas.drawFastHLine(static_cast<int16_t>(margin_x + teal_w), 23, gold_w, COL_GOLD);
    }

    const suzu::BadgeList active_badges =
        (core.state() == suzu::State::Monitor && !core.overlay().active)
            ? suzu::read_badges(core)
            : suzu::BadgeList{};

    const bool has_badge = (badge[0] != '\0');
    const char* raw_name = core.has_host_name()
                               ? core.host_name()
                               : (chip_id != nullptr ? chip_id : "SUZU");
    int16_t right_edge = static_cast<int16_t>(w - margin_x);
    if (has_badge) {
        const int16_t bw = static_cast<int16_t>(std::strlen(badge) * suzu::fonts::pf12::CHAR_W);
        const int16_t bx = static_cast<int16_t>(right_edge - bw);
        draw_text(canvas, PF12, bx, 6, badge, badge_col, false, 6);
        right_edge = static_cast<int16_t>(bx - 6);
    }
    int16_t text_clip_x1 = right_edge;
    if (active_badges.count > 0u) {
        const uint8_t max_vis = header_badge_max_vis(w, has_badge);
        render_header_badges(canvas, active_badges, right_edge, max_vis, now_ms, quiet);
        const uint8_t vis = active_badges.count > max_vis ? max_vis : active_badges.count;
        const int16_t win_w =
            static_cast<int16_t>(vis * BADGE_ICON_SIZE + (vis - 1u) * BADGE_ICON_GAP);
        const int16_t div_x = static_cast<int16_t>(right_edge - win_w - 4);
        text_clip_x1 = static_cast<int16_t>(div_x - 4);
    }

    const int16_t text_view_px =
        (text_clip_x1 > margin_x + 16) ? static_cast<int16_t>(text_clip_x1 - margin_x) : 16;

    // Alternate left header text between hostname and progress label, letting
    // overflowing strings finish one full scroll pass before switching.
    static bool alt_active = false;
    static bool alt_show_prog = false;
    static uint32_t alt_switched_ms = 0u;
    if (!prog.active) {
        alt_active = false;
        alt_show_prog = false;
        alt_switched_ms = now_ms;
    } else if (!alt_active) {
        alt_active = true;
        alt_show_prog = true;
        alt_switched_ms = now_ms;
    } else if (!quiet) {
        const char* cur_txt = alt_show_prog ? prog.label : raw_name;
        const int16_t overflow_px =
            static_cast<int16_t>(header_text_pixel_width(cur_txt) - text_view_px);
        uint32_t dwell_ms = HEADER_ALT_BASE_MS;
        if (overflow_px > 0) {
            const uint32_t needed = HEADER_ALT_HOLD_MS * 2u +
                                    static_cast<uint32_t>(overflow_px) * BADGE_STEP_MS;
            dwell_ms = (needed > dwell_ms) ? needed : dwell_ms;
            if (dwell_ms > HEADER_ALT_MAX_MS) {
                dwell_ms = HEADER_ALT_MAX_MS;
            }
        }
        if (static_cast<uint32_t>(now_ms - alt_switched_ms) >= dwell_ms) {
            alt_show_prog = !alt_show_prog;
            alt_switched_ms = now_ms;
        }
    }

    const bool show_prog_label = prog.active && alt_show_prog;
    const char* display_text = show_prog_label ? prog.label : raw_name;
    const uint32_t hold_ms = prog.active ? HEADER_ALT_HOLD_MS : BADGE_HOLD_MS;
    const int16_t scroll_px = header_scroll_px(display_text, text_view_px, now_ms, quiet, hold_ms);
    const uint16_t text_col = (show_prog_label && prog.waiting) ? COL_HOT_FG : COL_TEXT;
    draw_text_clipped(canvas, PF15, static_cast<int16_t>(margin_x - scroll_px), 4,
                      display_text, text_col, true, margin_x,
                      static_cast<int16_t>(margin_x + text_view_px));
}

inline void render_aurora_sky(GFXcanvas16& canvas,
                              uint16_t* buf,
                              int16_t y_top,
                              int16_t y_bot,
                              uint32_t now_ms,
                              bool quiet) {
    const int16_t w = canvas.width();
    const int16_t h = canvas.height();
    const int16_t sky_h = static_cast<int16_t>(y_bot - y_top);
    if (sky_h <= 0 || w <= 0 || h <= 0) {
        return;
    }
    const uint32_t t = quiet ? 42u : (now_ms / 45u);

    uint16_t row_bg[240];
    for (int16_t y = y_top; y < y_bot && y < 240; ++y) {
        const uint8_t grad = static_cast<uint8_t>(
            (static_cast<int32_t>(y - y_top) * 200) / sky_h);
        row_bg[y] = blend565(COL_BG, COL_BG_LOW, grad);
    }

    for (int16_t x = 0; x < w; ++x) {
        const int32_t w1 = sin_i(static_cast<uint32_t>(x * 2) + t);
        const int32_t w2 = sin_i(static_cast<uint32_t>(x * 5) - t * 2u + 73u);
        const int32_t w3 = sin_i(static_cast<uint32_t>(x * 9) + t * 3u + 150u);

        const int16_t y_base = static_cast<int16_t>(
            y_top + (sky_h * 72) / 100 + (w1 * sky_h) / 560);
        const int16_t band_h = static_cast<int16_t>((sky_h / 4) + (w2 + 127) / 6);

        const int32_t raw_amp = 145 + (w2 + w3) / 2;
        const uint8_t col_amp = static_cast<uint8_t>(
            std::clamp<int32_t>(raw_amp, 20, 235));

        const uint8_t hue_mix = static_cast<uint8_t>(
            std::clamp<int32_t>(w1 + 128, 0, 255));
        const uint16_t ray_col = blend565(COL_AUR_LO, COL_AUR_HI, hue_mix);

        const int16_t y_base2 = static_cast<int16_t>(
            y_top + (sky_h * 46) / 100 + (w2 * sky_h) / 720);
        const int16_t band_h2 = static_cast<int16_t>((sky_h / 7) + (w1 + 127) / 12);

        for (int16_t y = y_top; y < y_bot; ++y) {
            uint16_t px = row_bg[y];

            if (band_h > 0 && y <= y_base && y >= y_base - band_h) {
                const int32_t d = y_base - y;
                uint32_t vfade = 0;
                if (d < 5) {
                    vfade = static_cast<uint32_t>((d + 1) * 51);
                } else {
                    const int32_t rem = band_h - d;
                    vfade = static_cast<uint32_t>((rem * rem * 255) / (band_h * band_h));
                }
                const uint8_t a = static_cast<uint8_t>((vfade * col_amp) >> 8);
                px = blend565(px, ray_col, a);
            }

            if (band_h2 > 0 && y <= y_base2 && y >= y_base2 - band_h2) {
                const int32_t d2 = y_base2 - y;
                const int32_t rem2 = band_h2 - d2;
                const uint32_t vfade2 = static_cast<uint32_t>(
                    (rem2 * rem2 * 140) / (band_h2 * band_h2));
                const uint8_t a2 = static_cast<uint8_t>((vfade2 * col_amp) >> 8);
                px = blend565(px, COL_INFO, a2);
            }

            buf[static_cast<size_t>(y) * static_cast<size_t>(w) + static_cast<size_t>(x)] = px;
        }
    }

    // Twinkling stars
    for (const auto& s : STARS) {
        const int16_t sx = static_cast<int16_t>((static_cast<int32_t>(s.fx) * (w - 4)) / 255 + 2);
        const int16_t sy = static_cast<int16_t>(
            y_top + 2 + (static_cast<int32_t>(s.fy) * (sky_h - 6)) / 255);
        if (sy < y_top + 2 || sy >= y_bot - 4) {
            continue;
        }
        const int32_t tw = sin_i((t * s.speed) / 2u + s.phase);
        const uint8_t alpha = static_cast<uint8_t>(115 + (tw * 105) / 127);
        const size_t idx = static_cast<size_t>(sy) * static_cast<size_t>(w) + static_cast<size_t>(sx);
        buf[idx] = blend565(buf[idx], COL_TEXT, alpha);
    }

    // 3 drifting golden fireflies
    for (uint8_t i = 0; i < 3; ++i) {
        const int32_t sx = sin_i(t * (1u + i) / 2u + static_cast<uint32_t>(i) * 85u);
        const int32_t sy = sin_i(t * (2u + i) / 3u + static_cast<uint32_t>(i) * 113u + 64u);
        const int16_t fx = static_cast<int16_t>(w / 2 + (sx * ((w * 2) / 5)) / 127);
        const int16_t fy = static_cast<int16_t>(
            y_top + sky_h / 2 + (sy * (sky_h / 3)) / 127);

        const int32_t pulse_s = sin_i(t * 3u + static_cast<uint32_t>(i) * 91u);
        const uint8_t core_a = static_cast<uint8_t>(165 + (pulse_s * 90) / 127);
        const uint8_t halo_a = static_cast<uint8_t>(core_a / 3u);

        const int16_t dirs[4][2] = {{-1, 0}, {1, 0}, {0, -1}, {0, 1}};
        for (const auto& d : dirs) {
            const int16_t hx = static_cast<int16_t>(fx + d[0]);
            const int16_t hy = static_cast<int16_t>(fy + d[1]);
            if (hx >= 0 && hx < w && hy >= y_top && hy < y_bot) {
                const size_t hidx = static_cast<size_t>(hy) * static_cast<size_t>(w)
                                    + static_cast<size_t>(hx);
                buf[hidx] = blend565(buf[hidx], COL_GOLD, halo_a);
            }
        }
        if (fx >= 0 && fx < w && fy >= y_top && fy < y_bot) {
            const size_t fidx = static_cast<size_t>(fy) * static_cast<size_t>(w)
                                + static_cast<size_t>(fx);
            buf[fidx] = blend565(buf[fidx], COL_GOLD, core_a);
        }
    }
}

inline void render_overlay(GFXcanvas16& canvas, const suzu::Overlay& ov) {
    const int16_t w = canvas.width();
    const int16_t h = canvas.height();
    const int16_t px = (w >= 200) ? 8 : 5;
    const int16_t py = 28;
    const int16_t pw = static_cast<int16_t>(w - 2 * px);
    const int16_t ph = static_cast<int16_t>(h - py - 5);

    uint16_t accent = COL_INFO;
    const char* lvl_str = "INFO";
    switch (ov.level) {
        case suzu::Level::Info:
            accent = COL_INFO;
            lvl_str = "INFO";
            break;
        case suzu::Level::Ok:
            accent = COL_TEAL;
            lvl_str = "OK";
            break;
        case suzu::Level::Warn:
            accent = COL_WARN;
            lvl_str = "WARN";
            break;
        case suzu::Level::Error:
            accent = COL_CRIT;
            lvl_str = "ERROR";
            break;
    }

    canvas.fillRect(px, py, pw, ph, COL_CARD);
    canvas.drawRect(px, py, pw, ph, COL_BORDER);
    canvas.fillRect(px, py, 4, ph, accent);

    const int16_t tx = static_cast<int16_t>(px + 10);
    const int16_t hy = static_cast<int16_t>(py + 8);
    draw_text(canvas, PF12, tx, hy, lvl_str, accent, true, 6);

    const int16_t lvl_w = static_cast<int16_t>(
        std::strlen(lvl_str) * suzu::fonts::pf12::CHAR_W);
    const int16_t dot_x = static_cast<int16_t>(tx + lvl_w + 5);
    canvas.fillRect(dot_x, static_cast<int16_t>(hy + 5), 2, 2, COL_MUTED);

    const int16_t key_x = static_cast<int16_t>(dot_x + 6);
    const int16_t key_cols = static_cast<int16_t>(
        (px + pw - 6 - key_x) / suzu::fonts::pf12::CHAR_W);
    if (key_cols > 0) {
        draw_text(canvas, PF12, key_x, hy, ov.key, COL_MUTED, false, key_cols);
    }

    canvas.drawFastHLine(tx, static_cast<int16_t>(py + 24), static_cast<int16_t>(pw - 16), COL_BORDER);

    const char* body = (ov.text[0] != '\0') ? ov.text : ov.key;
    const int16_t body_cols = static_cast<int16_t>(
        (pw - 16) / suzu::fonts::pf15::CHAR_W);
    const int16_t body_lines = static_cast<int16_t>((ph - 34) / 17);
    draw_wrapped_text(canvas, PF15, tx, static_cast<int16_t>(py + 30), body, COL_TEXT,
                      body_cols > 4 ? body_cols : 4,
                      body_lines > 1 ? body_lines : 1, 17);
}

inline void render_identify(GFXcanvas16& canvas, const char* chip_id, uint32_t now_ms) {
    const int16_t w = canvas.width();
    const int16_t h = canvas.height();
    const bool alt = ((now_ms / 250u) & 1u) != 0u;
    const uint16_t border_col = alt ? COL_TEXT : COL_GOLD;
    const uint16_t title_col = alt ? COL_GOLD : COL_TEXT;

    canvas.fillScreen(COL_BG);
    for (int16_t i = 0; i < 3; ++i) {
        canvas.drawRect(i, i,
                        static_cast<int16_t>(w - 2 * i),
                        static_cast<int16_t>(h - 2 * i),
                        border_col);
    }

    const char* title = "SUZU";
    const int16_t title_w = 4 * suzu::fonts::pf22::CHAR_W;
    const int16_t mid_y = static_cast<int16_t>(h / 2 - 22);
    draw_text(canvas, PF22,
              static_cast<int16_t>((w - title_w) / 2), mid_y,
              title, title_col, false, 4);

    const char* id_str = (chip_id != nullptr) ? chip_id : "esp32";
    const int16_t id_len = static_cast<int16_t>(std::strlen(id_str));
    const int16_t id_w = static_cast<int16_t>(id_len * suzu::fonts::pf12::CHAR_W);
    draw_text(canvas, PF12,
              static_cast<int16_t>(std::max<int16_t>(6, (w - id_w) / 2)),
              static_cast<int16_t>(mid_y + 34),
              id_str, COL_TEAL, false, static_cast<int16_t>((w - 12) / suzu::fonts::pf12::CHAR_W));
}

/// Draw a brief transient HUD pill in the bottom-right corner after a button press.
inline void render_hud_badge(GFXcanvas16& canvas, const char* text) {
    if (text == nullptr || text[0] == '\0') {
        return;
    }
    const int16_t len = static_cast<int16_t>(std::strlen(text));
    const int16_t tw = static_cast<int16_t>(len * suzu::fonts::pf12::CHAR_W);
    const int16_t pw = static_cast<int16_t>(tw + 12);
    const int16_t ph = 18;
    const int16_t px = static_cast<int16_t>(canvas.width() - pw - 6);
    const int16_t py = static_cast<int16_t>(canvas.height() - ph - 6);

    canvas.fillRoundRect(px, py, pw, ph, 4, COL_BG);
    canvas.drawRoundRect(px, py, pw, ph, 4, COL_GOLD);
    draw_text(canvas, PF12, static_cast<int16_t>(px + 6), static_cast<int16_t>(py + 3),
              text, COL_GOLD, true, len);
}

/// Shared idle/identify/overlay preamble. Returns true if the frame is complete.
inline bool render_common_preamble(GFXcanvas16& canvas,
                                   uint16_t* buf,
                                   const suzu::Core& core,
                                   const char* chip_id,
                                   uint32_t now_ms) {
    if (core.identifying()) {
        render_identify(canvas, chip_id, now_ms);
        return true;
    }
    const suzu::State st = core.state();
    if (st == suzu::State::UnnamedIdle) {
        render_aurora_sky(canvas, buf, 0, canvas.height(), now_ms, core.quiet());
        return true;
    }

    render_header(canvas, core, chip_id, now_ms);

    if (st == suzu::State::NamedIdle) {
        render_aurora_sky(canvas, buf, 24, canvas.height(), now_ms, core.quiet());
        return true;
    }

    if (core.overlay().active) {
        canvas.fillRect(0, 24, canvas.width(), static_cast<int16_t>(canvas.height() - 24), COL_BG);
        render_overlay(canvas, core.overlay());
        return true;
    }

    return false;
}

} // namespace ui
} // namespace suzu::tdisplay
