#pragma once

#include <Arduino.h>
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "face.hpp"
#include "profont12.hpp"
#include "profont15.hpp"
#include "profont22.hpp"

namespace suzu::tdisplay {

namespace aurora_detail {

constexpr uint16_t rgb565(uint8_t r, uint8_t g, uint8_t b) {
    return static_cast<uint16_t>(((r & 0xF8u) << 8) | ((g & 0xFCu) << 3) | (b >> 3));
}

// Deep midnight palette
inline constexpr uint16_t COL_BG     = rgb565(0x08, 0x0C, 0x18);
inline constexpr uint16_t COL_BG_LOW = rgb565(0x0C, 0x14, 0x28);
inline constexpr uint16_t COL_CARD   = rgb565(0x0E, 0x15, 0x26);
inline constexpr uint16_t COL_BORDER = rgb565(0x1B, 0x29, 0x40);
inline constexpr uint16_t COL_TEXT   = rgb565(0xEA, 0xEC, 0xE4);
inline constexpr uint16_t COL_MUTED  = rgb565(0x74, 0x94, 0xA4);
inline constexpr uint16_t COL_TEAL   = rgb565(0x48, 0xC0, 0xB0);
inline constexpr uint16_t COL_GOLD   = rgb565(0xE8, 0xB8, 0x68);
inline constexpr uint16_t COL_WARN   = rgb565(0xF8, 0xA8, 0x48);
inline constexpr uint16_t COL_CRIT   = rgb565(0xF0, 0x58, 0x50);
inline constexpr uint16_t COL_INFO   = rgb565(0x78, 0xAF, 0xF0);
inline constexpr uint16_t COL_AUR_HI = rgb565(0x60, 0xE0, 0xC8);
inline constexpr uint16_t COL_AUR_LO = rgb565(0x38, 0x70, 0xB8);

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
    // Bhaskara-inspired integer sine over 0..255 -> -127..127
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

struct MetricItem {
    const char* label;
    const char* raw;
    uint8_t pct;
    bool has_pct;
};

struct Star {
    int16_t x;
    int16_t y;
    uint8_t phase;
    uint8_t speed;
};

inline constexpr Star STARS[] = {
    {18, 12, 10, 2},  {47, 29, 72, 3},   {83, 16, 140, 2},  {119, 34, 200, 1},
    {154, 14, 35, 3}, {192, 27, 95, 2},  {224, 18, 165, 2}, {31, 52, 210, 1},
    {68, 44, 48, 3},  {105, 58, 120, 2}, {139, 41, 185, 3}, {176, 54, 25, 1},
    {211, 47, 88, 2}, {14, 78, 152, 2},  {92, 74, 230, 1},  {163, 79, 64, 3},
    {205, 72, 110, 2}, {230, 86, 192, 1},
};

} // namespace aurora_detail

/// Aurora face for LilyGO T-Display (240x135 RGB565 landscape).
class FaceAurora : public Face {
public:
    const char* name() const override { return "aurora"; }

    void render(GFXcanvas16& canvas,
                const suzu::Core& core,
                const char* chip_id,
                uint32_t now_ms) override {
        uint16_t* buf = canvas.getBuffer();
        if (buf == nullptr) {
            return;
        }

        if (core.identifying()) {
            render_identify(canvas, chip_id, now_ms);
            return;
        }

        const suzu::State st = core.state();
        if (st == suzu::State::UnnamedIdle) {
            render_aurora_sky(canvas, buf, 0, SCREEN_H, now_ms, core.quiet());
            return;
        }

        // NamedIdle and Monitor both keep the identity header bar.
        render_header(canvas, core, chip_id, now_ms);

        if (st == suzu::State::NamedIdle) {
            render_aurora_sky(canvas, buf, 24, SCREEN_H, now_ms, core.quiet());
            return;
        }

        // Monitor mode (with optional timed overlay or progress strip)
        if (core.overlay().active) {
            canvas.fillRect(0, 24, SCREEN_W, SCREEN_H - 24, aurora_detail::COL_BG);
            render_overlay(canvas, core.overlay());
            return;
        }

        render_monitor(canvas, buf, core, now_ms);
    }

private:
    static void render_header(GFXcanvas16& canvas,
                              const suzu::Core& core,
                              const char* chip_id,
                              uint32_t now_ms) {
        using namespace aurora_detail;
        canvas.fillRect(0, 0, SCREEN_W, 24, COL_BG);

        const char* raw_name = core.has_host_name()
                                   ? core.host_name()
                                   : (chip_id != nullptr ? chip_id : "SUZU");
        const size_t name_len = std::strlen(raw_name);
        const bool quiet = core.quiet();
        const size_t view_chars = 30;
        const size_t scroll = suzu::bounce_scroll_offset(
            name_len, view_chars, now_ms, 220, quiet);
        const int16_t max_chars = quiet ? 25 : 30;

        draw_text(canvas, PF15, 10, 4, raw_name + scroll, COL_TEXT, true, max_chars);

        if (quiet) {
            draw_text(canvas, PF12,
                      SCREEN_W - 10 - (5 * suzu::fonts::pf12::CHAR_W), 6,
                      "QUIET", COL_MUTED, false, 5);
        }

        // 1-px divider with 36-px teal/gold identity accent segment on the left
        canvas.drawFastHLine(0, 23, SCREEN_W, COL_BORDER);
        canvas.drawFastHLine(10, 23, 24, COL_TEAL);
        canvas.drawFastHLine(34, 23, 12, COL_GOLD);
    }

    static void render_aurora_sky(GFXcanvas16& canvas,
                                  uint16_t* buf,
                                  int16_t y_top,
                                  int16_t y_bot,
                                  uint32_t now_ms,
                                  bool quiet) {
        using namespace aurora_detail;
        const int16_t sky_h = static_cast<int16_t>(y_bot - y_top);
        if (sky_h <= 0) {
            return;
        }
        const uint32_t t = quiet ? 42u : (now_ms / 45u);

        // Precompute sky row background gradient
        uint16_t row_bg[SCREEN_H];
        for (int16_t y = y_top; y < y_bot; ++y) {
            const uint8_t grad = static_cast<uint8_t>(
                (static_cast<int32_t>(y - y_top) * 200) / sky_h);
            row_bg[y] = blend565(COL_BG, COL_BG_LOW, grad);
        }

        // Undulating vertical aurora curtains column by column
        for (int16_t x = 0; x < SCREEN_W; ++x) {
            const int32_t w1 = sin_i(static_cast<uint32_t>(x * 2) + t);
            const int32_t w2 = sin_i(static_cast<uint32_t>(x * 5) - t * 2u + 73u);
            const int32_t w3 = sin_i(static_cast<uint32_t>(x * 9) + t * 3u + 150u);

            const int16_t y_base = static_cast<int16_t>(
                y_top + (sky_h * 72) / 100 + (w1 * sky_h) / 560);
            const int16_t band_h = static_cast<int16_t>(28 + (w2 + 127) / 6);

            const int32_t raw_amp = 145 + (w2 + w3) / 2;
            const uint8_t col_amp = static_cast<uint8_t>(
                std::clamp<int32_t>(raw_amp, 20, 235));

            const uint8_t hue_mix = static_cast<uint8_t>(
                std::clamp<int32_t>(w1 + 128, 0, 255));
            const uint16_t ray_col = blend565(COL_AUR_LO, COL_AUR_HI, hue_mix);

            // Secondary subtle upper ribbon
            const int16_t y_base2 = static_cast<int16_t>(
                y_top + (sky_h * 46) / 100 + (w2 * sky_h) / 720);
            const int16_t band_h2 = static_cast<int16_t>(18 + (w1 + 127) / 12);

            for (int16_t y = y_top; y < y_bot; ++y) {
                uint16_t px = row_bg[y];

                if (y <= y_base && y >= y_base - band_h) {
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

                if (y <= y_base2 && y >= y_base2 - band_h2) {
                    const int32_t d2 = y_base2 - y;
                    const int32_t rem2 = band_h2 - d2;
                    const uint32_t vfade2 = static_cast<uint32_t>(
                        (rem2 * rem2 * 140) / (band_h2 * band_h2));
                    const uint8_t a2 = static_cast<uint8_t>((vfade2 * col_amp) >> 8);
                    px = blend565(px, COL_INFO, a2);
                }

                buf[static_cast<size_t>(y) * SCREEN_W + static_cast<size_t>(x)] = px;
            }
        }

        // Twinkling stars
        for (const auto& s : STARS) {
            if (s.y < y_top + 2 || s.y >= y_bot - 4) {
                continue;
            }
            const int32_t tw = sin_i((t * s.speed) / 2u + s.phase);
            const uint8_t alpha = static_cast<uint8_t>(115 + (tw * 105) / 127);
            const size_t idx = static_cast<size_t>(s.y) * SCREEN_W + static_cast<size_t>(s.x);
            buf[idx] = blend565(buf[idx], COL_TEXT, alpha);
        }

        // 3 drifting golden fireflies
        for (uint8_t i = 0; i < 3; ++i) {
            const int32_t sx = sin_i(t * (1u + i) / 2u + static_cast<uint32_t>(i) * 85u);
            const int32_t sy = sin_i(t * (2u + i) / 3u + static_cast<uint32_t>(i) * 113u + 64u);
            const int16_t fx = static_cast<int16_t>(120 + (sx * 98) / 127);
            const int16_t fy = static_cast<int16_t>(
                y_top + sky_h / 2 + (sy * (sky_h / 3)) / 127);

            const int32_t pulse_s = sin_i(t * 3u + static_cast<uint32_t>(i) * 91u);
            const uint8_t core_a = static_cast<uint8_t>(165 + (pulse_s * 90) / 127);
            const uint8_t halo_a = static_cast<uint8_t>(core_a / 3u);

            const int16_t dirs[4][2] = {{-1, 0}, {1, 0}, {0, -1}, {0, 1}};
            for (const auto& d : dirs) {
                const int16_t hx = static_cast<int16_t>(fx + d[0]);
                const int16_t hy = static_cast<int16_t>(fy + d[1]);
                if (hx >= 0 && hx < SCREEN_W && hy >= y_top && hy < y_bot) {
                    const size_t hidx = static_cast<size_t>(hy) * SCREEN_W + static_cast<size_t>(hx);
                    buf[hidx] = blend565(buf[hidx], COL_GOLD, halo_a);
                }
            }
            if (fx >= 0 && fx < SCREEN_W && fy >= y_top && fy < y_bot) {
                const size_t fidx = static_cast<size_t>(fy) * SCREEN_W + static_cast<size_t>(fx);
                buf[fidx] = blend565(buf[fidx], COL_GOLD, core_a);
            }
        }
        (void)canvas;
    }

    static void render_monitor(GFXcanvas16& canvas,
                               uint16_t* buf,
                               const suzu::Core& core,
                               uint32_t now_ms) {
        using namespace aurora_detail;

        struct KeySpec {
            const char* key;
            const char* label;
        };
        static constexpr KeySpec SPECS[4] = {
            {"sys.cpu", "CPU"},
            {"sys.mem", "MEM"},
            {"sys.disk", "DISK"},
            {"sys.gpu", "GPU"},
        };

        MetricItem items[4]{};
        size_t count = 0;
        for (const auto& spec : SPECS) {
            const char* val = core.get(spec.key);
            if (val != nullptr && val[0] != '\0') {
                uint8_t pct = 0;
                const bool ok = parse_percent(val, pct);
                items[count++] = MetricItem{spec.label, val, pct, ok};
            }
        }

        // Check for active progress.* entry
        const suzu::Entry* progress_entry = nullptr;
        for (size_t i = 0; i < core.entry_count(); ++i) {
            const suzu::Entry* e = core.entry(i);
            if (e != nullptr && std::strncmp(e->key, "progress.", 9) == 0 && e->val[0] != '\0') {
                progress_entry = e;
                break;
            }
        }
        const bool has_progress = (progress_entry != nullptr);
        const int16_t body_bot = has_progress ? 116 : SCREEN_H;

        if (count == 0) {
            render_aurora_sky(canvas, buf, 24, body_bot, now_ms, core.quiet());
            if (has_progress) {
                render_progress_strip(canvas, progress_entry);
            }
            return;
        }

        canvas.fillRect(0, 24, SCREEN_W, SCREEN_H - 24, COL_BG);

        const int16_t top = 29;
        const int16_t bottom = has_progress ? 114 : 129;
        const int16_t avail_h = static_cast<int16_t>(bottom - top);
        const int16_t margin_x = 10;
        const int16_t avail_w = SCREEN_W - 2 * margin_x; // 220

        if (count == 4) {
            const int16_t gap_x = 8;
            const int16_t gap_y = 6;
            const int16_t cw = static_cast<int16_t>((avail_w - gap_x) / 2);
            const int16_t ch = static_cast<int16_t>((avail_h - gap_y) / 2);
            for (size_t i = 0; i < 4; ++i) {
                const int16_t col = static_cast<int16_t>(i % 2u);
                const int16_t row = static_cast<int16_t>(i / 2u);
                const int16_t cx = static_cast<int16_t>(margin_x + col * (cw + gap_x));
                const int16_t cy = static_cast<int16_t>(top + row * (ch + gap_y));
                draw_metric_card(canvas, cx, cy, cw, ch, items[i], false);
            }
        } else if (count == 3) {
            const int16_t gap_x = 6;
            const int16_t cw = static_cast<int16_t>((avail_w - 2 * gap_x) / 3);
            for (size_t i = 0; i < 3; ++i) {
                const int16_t cx = static_cast<int16_t>(
                    margin_x + static_cast<int16_t>(i) * (cw + gap_x));
                draw_metric_card(canvas, cx, top, cw, avail_h, items[i], true);
            }
        } else if (count == 2) {
            const int16_t gap_x = 8;
            const int16_t cw = static_cast<int16_t>((avail_w - gap_x) / 2);
            for (size_t i = 0; i < 2; ++i) {
                const int16_t cx = static_cast<int16_t>(
                    margin_x + static_cast<int16_t>(i) * (cw + gap_x));
                draw_metric_card(canvas, cx, top, cw, avail_h, items[i], false);
            }
        } else {
            draw_metric_card(canvas, margin_x, top, avail_w, avail_h, items[0], false);
        }

        if (has_progress) {
            render_progress_strip(canvas, progress_entry);
        }
    }

    static void draw_metric_card(GFXcanvas16& canvas,
                                 int16_t cx,
                                 int16_t cy,
                                 int16_t cw,
                                 int16_t ch,
                                 const aurora_detail::MetricItem& item,
                                 bool stacked) {
        using namespace aurora_detail;
        canvas.fillRoundRect(cx, cy, cw, ch, 4, COL_CARD);
        canvas.drawRoundRect(cx, cy, cw, ch, 4, COL_BORDER);

        char val_buf[16];
        uint16_t val_col = COL_TEXT;
        if (item.has_pct) {
            std::snprintf(val_buf, sizeof(val_buf), "%u%%", static_cast<unsigned>(item.pct));
            val_col = metric_color(item.pct);
        } else {
            std::snprintf(val_buf, sizeof(val_buf), "%s", item.raw);
        }

        const int16_t val_len = static_cast<int16_t>(std::strlen(val_buf));
        const int16_t val_w = static_cast<int16_t>(val_len * suzu::fonts::pf22::CHAR_W);

        if (stacked) {
            draw_text(canvas, PF12,
                      static_cast<int16_t>(cx + 8), static_cast<int16_t>(cy + 10),
                      item.label, COL_MUTED, true, 6);
            const int16_t vx = static_cast<int16_t>(
                std::max<int16_t>(cx + 4, cx + cw - 8 - val_w));
            const int16_t vy = static_cast<int16_t>(
                cy + ch - 12 - suzu::fonts::pf22::CHAR_H);
            draw_text(canvas, PF22, vx, vy, val_buf, val_col, false, 5);
        } else {
            const int16_t ly = static_cast<int16_t>(
                cy + (ch - suzu::fonts::pf12::CHAR_H) / 2);
            const int16_t vy = static_cast<int16_t>(
                cy + (ch - suzu::fonts::pf22::CHAR_H) / 2);
            const int16_t vx = static_cast<int16_t>(
                std::max<int16_t>(cx + 40, cx + cw - 8 - val_w));
            draw_text(canvas, PF12,
                      static_cast<int16_t>(cx + 8), ly,
                      item.label, COL_MUTED, true, 6);
            draw_text(canvas, PF22, vx, vy, val_buf, val_col, false, 5);
        }
    }

    static void render_progress_strip(GFXcanvas16& canvas, const suzu::Entry* entry) {
        using namespace aurora_detail;
        // Compact progress strip at y = 118..134
        canvas.fillRect(0, 118, SCREEN_W, 17, COL_CARD);
        canvas.drawFastHLine(0, 118, SCREEN_W, COL_BORDER);

        const char* label = entry->key + 9; // after "progress."
        if (label[0] == '\0') {
            label = "TASK";
        }
        draw_text(canvas, PF12, 10, 120, label, COL_MUTED, true, 20);

        uint8_t pct = 0;
        if (parse_percent(entry->val, pct)) {
            char pct_buf[8];
            std::snprintf(pct_buf, sizeof(pct_buf), "%u%%", static_cast<unsigned>(pct));
            const int16_t pw = static_cast<int16_t>(
                std::strlen(pct_buf) * suzu::fonts::pf12::CHAR_W);
            draw_text(canvas, PF12,
                      static_cast<int16_t>(SCREEN_W - 10 - pw), 120,
                      pct_buf, COL_TEAL, false, 5);

            const int16_t bar_w = SCREEN_W - 20;
            const int16_t fill_w = static_cast<int16_t>((bar_w * pct) / 100u);
            canvas.fillRect(10, 132, bar_w, 2, COL_BORDER);
            if (fill_w > 0) {
                canvas.fillRect(10, 132, fill_w, 2, COL_TEAL);
            }
        } else {
            const int16_t vw = static_cast<int16_t>(
                std::min<size_t>(std::strlen(entry->val), 14u) * suzu::fonts::pf12::CHAR_W);
            draw_text(canvas, PF12,
                      static_cast<int16_t>(SCREEN_W - 10 - vw), 120,
                      entry->val, COL_TEAL, false, 14);
        }
    }

    static void render_overlay(GFXcanvas16& canvas, const suzu::Overlay& ov) {
        using namespace aurora_detail;
        const int16_t px = 8;
        const int16_t py = 28;
        const int16_t pw = SCREEN_W - 16; // 224
        const int16_t ph = 102;           // y = 28..129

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
        // 4-px color-coded vertical accent stripe on the left
        canvas.fillRect(px, py, 4, ph, accent);

        const int16_t tx = px + 12; // 20
        const int16_t hy = py + 8;  // 36
        draw_text(canvas, PF12, tx, hy, lvl_str, accent, true, 6);

        const int16_t lvl_w = static_cast<int16_t>(
            std::strlen(lvl_str) * suzu::fonts::pf12::CHAR_W);
        const int16_t dot_x = static_cast<int16_t>(tx + lvl_w + 5);
        canvas.fillRect(dot_x, hy + 5, 2, 2, COL_MUTED);

        draw_text(canvas, PF12,
                  static_cast<int16_t>(dot_x + 7), hy, ov.key, COL_MUTED, false, 26);

        canvas.drawFastHLine(tx, py + 24, pw - 20, COL_BORDER);

        const char* body = (ov.text[0] != '\0') ? ov.text : ov.key;
        draw_wrapped_text(canvas, PF15, tx, py + 30, body, COL_TEXT, 28, 4, 17);
    }

    static void render_identify(GFXcanvas16& canvas,
                                const char* chip_id,
                                uint32_t now_ms) {
        using namespace aurora_detail;
        const bool alt = ((now_ms / 250u) & 1u) != 0u;
        const uint16_t border_col = alt ? COL_TEXT : COL_GOLD;
        const uint16_t title_col = alt ? COL_GOLD : COL_TEXT;

        canvas.fillScreen(COL_BG);
        for (int16_t i = 0; i < 3; ++i) {
            canvas.drawRect(i, i,
                            static_cast<int16_t>(SCREEN_W - 2 * i),
                            static_cast<int16_t>(SCREEN_H - 2 * i),
                            border_col);
        }

        const char* title = "SUZU";
        const int16_t title_w = 4 * suzu::fonts::pf22::CHAR_W;
        draw_text(canvas, PF22,
                  static_cast<int16_t>((SCREEN_W - title_w) / 2), 42,
                  title, title_col, false, 4);

        const char* id_str = (chip_id != nullptr) ? chip_id : "esp32";
        const int16_t id_len = static_cast<int16_t>(std::strlen(id_str));
        const int16_t id_w = static_cast<int16_t>(id_len * suzu::fonts::pf12::CHAR_W);
        draw_text(canvas, PF12,
                  static_cast<int16_t>(std::max<int16_t>(8, (SCREEN_W - id_w) / 2)), 76,
                  id_str, COL_TEAL, false, 32);
    }
};

} // namespace suzu::tdisplay
