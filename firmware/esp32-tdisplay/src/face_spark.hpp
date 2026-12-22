#pragma once

#include <Arduino.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "face.hpp"
#include "tdisplay_ui.hpp"

namespace suzu::tdisplay {

/// Live rolling sparkline face for LilyGO T-Display (240x135 landscape & 135x240 portrait).
class FaceSpark : public Face {
public:
    explicit FaceSpark(const MetricHistory* history) : history_(history) {}

    const char* name() const override { return "spark"; }

    void render(GFXcanvas16& canvas,
                const suzu::Core& core,
                const char* chip_id,
                uint32_t now_ms) override {
        uint16_t* buf = canvas.getBuffer();
        if (buf == nullptr) {
            return;
        }
        if (ui::render_common_preamble(canvas, buf, core, chip_id, now_ms)) {
            return;
        }
        render_monitor(canvas, buf, core, now_ms);
    }

private:
    const MetricHistory* history_;

    void render_monitor(GFXcanvas16& canvas,
                        uint16_t* buf,
                        const suzu::Core& core,
                        uint32_t now_ms) const {
        using namespace ui;
        const int16_t w = canvas.width();
        const int16_t h = canvas.height();
        const bool portrait = (h > w);

        MetricItem items[4]{};
        const size_t count = collect_metrics(core, items);
        const suzu::Entry* progress_entry = find_progress(core);
        const bool has_progress = (progress_entry != nullptr);
        const int16_t body_bot = has_progress ? static_cast<int16_t>(h - 19) : h;

        if (count == 0) {
            render_aurora_sky(canvas, buf, 24, body_bot, now_ms, core.quiet());
            if (has_progress) {
                render_progress_strip(canvas, progress_entry);
            }
            return;
        }

        canvas.fillRect(0, 24, w, static_cast<int16_t>(h - 24), COL_BG);

        const int16_t top = 29;
        const int16_t bottom = has_progress ? static_cast<int16_t>(h - 21) : static_cast<int16_t>(h - 6);
        const int16_t avail_h = static_cast<int16_t>(bottom - top);
        const int16_t margin_x = portrait ? 6 : 8;
        const int16_t avail_w = static_cast<int16_t>(w - 2 * margin_x);
        const bool blink_off = suzu::hot_blink_hidden(now_ms, core.quiet());

        if (portrait || count == 1) {
            const int16_t gap_y = 5;
            const int16_t ch = static_cast<int16_t>(
                (avail_h - gap_y * static_cast<int16_t>(count - 1)) / static_cast<int16_t>(count));
            for (size_t i = 0; i < count; ++i) {
                const int16_t cy = static_cast<int16_t>(top + static_cast<int16_t>(i) * (ch + gap_y));
                draw_spark_card(canvas, margin_x, cy, avail_w, ch, items[i], blink_off);
            }
        } else if (count == 2) {
            const int16_t gap_x = 6;
            const int16_t cw = static_cast<int16_t>((avail_w - gap_x) / 2);
            for (size_t i = 0; i < 2; ++i) {
                const int16_t cx = static_cast<int16_t>(
                    margin_x + static_cast<int16_t>(i) * (cw + gap_x));
                draw_spark_card(canvas, cx, top, cw, avail_h, items[i], blink_off);
            }
        } else {
            // 3 or 4 metrics in landscape: crisp 2x2 grid (if 3 metrics, 3rd spans full bottom width!).
            const int16_t gap_x = 6;
            const int16_t gap_y = 5;
            const int16_t cw = static_cast<int16_t>((avail_w - gap_x) / 2);
            const int16_t ch = static_cast<int16_t>((avail_h - gap_y) / 2);
            for (size_t i = 0; i < count; ++i) {
                if (count == 3 && i == 2) {
                    draw_spark_card(canvas, margin_x, static_cast<int16_t>(top + ch + gap_y),
                                    avail_w, ch, items[i], blink_off);
                } else {
                    const int16_t col = static_cast<int16_t>(i % 2u);
                    const int16_t row = static_cast<int16_t>(i / 2u);
                    const int16_t cx = static_cast<int16_t>(margin_x + col * (cw + gap_x));
                    const int16_t cy = static_cast<int16_t>(top + row * (ch + gap_y));
                    draw_spark_card(canvas, cx, cy, cw, ch, items[i], blink_off);
                }
            }
        }

        if (has_progress) {
            render_progress_strip(canvas, progress_entry);
        }
    }

    void draw_spark_card(GFXcanvas16& canvas,
                         int16_t cx,
                         int16_t cy,
                         int16_t cw,
                         int16_t ch,
                         const ui::MetricItem& item,
                         bool blink_off) const {
        using namespace ui;
        const uint16_t card_bg = item.hot ? COL_HOT_BG : COL_CARD;
        const uint16_t card_border = item.hot ? COL_HOT_FG : COL_BORDER;
        const uint16_t lbl_col = item.hot ? COL_HOT_FG : COL_MUTED;
        const uint16_t track_col = item.hot ? blend565(COL_HOT_BG, COL_HOT_FG, 50) : COL_TRACK;
        canvas.fillRoundRect(cx, cy, cw, ch, 4, card_bg);
        canvas.drawRoundRect(cx, cy, cw, ch, 4, card_border);

        char val_buf[16];
        uint16_t accent = item.hot ? COL_HOT_FG : COL_TEAL;
        uint16_t val_col = item.hot ? COL_HOT_FG : COL_TEXT;
        if (item.has_pct) {
            std::snprintf(val_buf, sizeof(val_buf), "%u%%", static_cast<unsigned>(item.pct));
            if (!item.hot) {
                accent = accent_for_percent(item.pct);
                val_col = metric_color(item.pct);
            }
        } else {
            std::snprintf(val_buf, sizeof(val_buf), "%s", item.raw);
        }

        draw_text(canvas, PF12, static_cast<int16_t>(cx + 6), static_cast<int16_t>(cy + 4),
                  item.label, lbl_col, true, 6);

        if (!(item.hot && blink_off)) {
            const int16_t vw = static_cast<int16_t>(
                std::strlen(val_buf) * suzu::fonts::pf12::CHAR_W);
            draw_text(canvas, PF12,
                      static_cast<int16_t>(std::max<int16_t>(cx + 36, cx + cw - 6 - vw)),
                      static_cast<int16_t>(cy + 4),
                      val_buf, val_col, false, 6);
        }

        // Sparkline plot box
        const int16_t px = static_cast<int16_t>(cx + 5);
        const int16_t py = static_cast<int16_t>(cy + 18);
        const int16_t pw = static_cast<int16_t>(cw - 10);
        const int16_t ph = static_cast<int16_t>(ch - 23);
        if (pw < 8 || ph < 6) {
            return;
        }

        // Subtle baseline & 50% guide line
        const int16_t mid_y = static_cast<int16_t>(py + ph / 2);
        for (int16_t x = px; x < px + pw; x += 4) {
            canvas.drawPixel(x, mid_y, track_col);
        }
        canvas.drawFastHLine(px, static_cast<int16_t>(py + ph - 1), pw, track_col);

        const uint16_t fill_col = blend565(card_bg, accent, 85);
        const size_t n = (history_ != nullptr) ? history_->count[item.series] : 0u;
        if (n == 0u) {
            // Fall back to a flat line at the current percentage until history fills.
            const uint8_t v = item.has_pct ? item.pct : 0u;
            const int16_t bar_h = static_cast<int16_t>((static_cast<int32_t>(v) * (ph - 1)) / 100);
            const int16_t top_y = static_cast<int16_t>(py + ph - 1 - bar_h);
            if (bar_h > 0) {
                canvas.fillRect(px, top_y, pw, bar_h, fill_col);
            }
            canvas.drawFastHLine(px, top_y, pw, accent);
            return;
        }

        // Right-aligned bar columns so incoming samples stream cleanly from the right.
        const int16_t step_px = std::max<int16_t>(1, static_cast<int16_t>(pw / static_cast<int16_t>(HISTORY_LEN)));
        const int16_t max_cols = std::min<int16_t>(static_cast<int16_t>(HISTORY_LEN), static_cast<int16_t>(pw / step_px));
        const size_t draw_n = std::min<size_t>(n, static_cast<size_t>(max_cols));
        const size_t start_i = n - draw_n;
        const int16_t start_x = static_cast<int16_t>(px + pw - static_cast<int16_t>(draw_n) * step_px);

        int16_t prev_y = -1;
        for (size_t i = 0; i < draw_n; ++i) {
            const uint8_t v = history_->at(item.series, start_i + i);
            const int16_t bar_h = static_cast<int16_t>((static_cast<int32_t>(v) * (ph - 1)) / 100);
            const int16_t col_x = static_cast<int16_t>(start_x + static_cast<int16_t>(i) * step_px);
            const int16_t top_y = static_cast<int16_t>(py + ph - 1 - bar_h);

            if (bar_h > 0) {
                canvas.fillRect(col_x, top_y, step_px, bar_h, fill_col);
            }
            canvas.drawFastHLine(col_x, top_y, step_px, accent);
            if (prev_y >= 0 && std::abs(top_y - prev_y) > 1) {
                const int16_t y0 = std::min(prev_y, top_y);
                const int16_t y1 = std::max(prev_y, top_y);
                canvas.drawFastVLine(col_x, y0, static_cast<int16_t>(y1 - y0 + 1), accent);
            }
            prev_y = top_y;
        }
    }
};

} // namespace suzu::tdisplay
