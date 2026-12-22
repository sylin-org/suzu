#pragma once

#include <Arduino.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "face.hpp"
#include "tdisplay_ui.hpp"

namespace suzu::tdisplay {

/// Aurora face for LilyGO T-Display (adapts cleanly to 240x135 landscape & 135x240 portrait).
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
        if (ui::render_common_preamble(canvas, buf, core, chip_id, now_ms)) {
            return;
        }
        render_monitor(canvas, buf, core, now_ms);
    }

private:
    static void render_monitor(GFXcanvas16& canvas,
                               uint16_t* buf,
                               const suzu::Core& core,
                               uint32_t now_ms) {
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
        const int16_t margin_x = portrait ? 6 : 10;
        const int16_t avail_w = static_cast<int16_t>(w - 2 * margin_x);
        const bool blink_off = suzu::hot_blink_hidden(now_ms, core.quiet());

        if (portrait) {
            // Portrait 135x240: crisp vertical stack of full-width metric cards.
            const int16_t gap_y = 6;
            const int16_t ch = static_cast<int16_t>(
                (avail_h - gap_y * static_cast<int16_t>(count - 1)) / static_cast<int16_t>(count));
            for (size_t i = 0; i < count; ++i) {
                const int16_t cy = static_cast<int16_t>(top + static_cast<int16_t>(i) * (ch + gap_y));
                draw_metric_card(canvas, margin_x, cy, avail_w, ch, items[i], false, true, blink_off);
            }
        } else if (count == 4) {
            const int16_t gap_x = 8;
            const int16_t gap_y = 6;
            const int16_t cw = static_cast<int16_t>((avail_w - gap_x) / 2);
            const int16_t ch = static_cast<int16_t>((avail_h - gap_y) / 2);
            for (size_t i = 0; i < 4; ++i) {
                const int16_t col = static_cast<int16_t>(i % 2u);
                const int16_t row = static_cast<int16_t>(i / 2u);
                const int16_t cx = static_cast<int16_t>(margin_x + col * (cw + gap_x));
                const int16_t cy = static_cast<int16_t>(top + row * (ch + gap_y));
                draw_metric_card(canvas, cx, cy, cw, ch, items[i], false, false, blink_off);
            }
        } else if (count == 3) {
            const int16_t gap_x = 6;
            const int16_t cw = static_cast<int16_t>((avail_w - 2 * gap_x) / 3);
            for (size_t i = 0; i < 3; ++i) {
                const int16_t cx = static_cast<int16_t>(
                    margin_x + static_cast<int16_t>(i) * (cw + gap_x));
                draw_metric_card(canvas, cx, top, cw, avail_h, items[i], true, false, blink_off);
            }
        } else if (count == 2) {
            const int16_t gap_x = 8;
            const int16_t cw = static_cast<int16_t>((avail_w - gap_x) / 2);
            for (size_t i = 0; i < 2; ++i) {
                const int16_t cx = static_cast<int16_t>(
                    margin_x + static_cast<int16_t>(i) * (cw + gap_x));
                draw_metric_card(canvas, cx, top, cw, avail_h, items[i], false, false, blink_off);
            }
        } else {
            draw_metric_card(canvas, margin_x, top, avail_w, avail_h, items[0], false, false, blink_off);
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
                                 const ui::MetricItem& item,
                                 bool stacked,
                                 bool with_bar,
                                 bool blink_off) {
        using namespace ui;
        const uint16_t card_bg = item.hot ? COL_HOT_BG : COL_CARD;
        const uint16_t card_border = item.hot ? COL_HOT_FG : COL_BORDER;
        const uint16_t lbl_col = item.hot ? COL_HOT_FG : COL_MUTED;
        canvas.fillRoundRect(cx, cy, cw, ch, 4, card_bg);
        canvas.drawRoundRect(cx, cy, cw, ch, 4, card_border);

        char val_buf[16];
        uint16_t val_col = item.hot ? COL_HOT_FG : COL_TEXT;
        if (item.has_pct) {
            std::snprintf(val_buf, sizeof(val_buf), "%u%%", static_cast<unsigned>(item.pct));
            if (!item.hot) {
                val_col = metric_color(item.pct);
            }
        } else {
            std::snprintf(val_buf, sizeof(val_buf), "%s", item.raw);
        }

        const bool show_val = !(item.hot && blink_off);
        const int16_t val_len = static_cast<int16_t>(std::strlen(val_buf));
        const int16_t val_w = static_cast<int16_t>(val_len * suzu::fonts::pf22::CHAR_W);

        if (stacked) {
            draw_text(canvas, PF12,
                      static_cast<int16_t>(cx + 8), static_cast<int16_t>(cy + 10),
                      item.label, lbl_col, true, 6);
            if (show_val) {
                const int16_t vx = static_cast<int16_t>(
                    std::max<int16_t>(cx + 4, cx + cw - 8 - val_w));
                const int16_t vy = static_cast<int16_t>(
                    cy + ch - 12 - suzu::fonts::pf22::CHAR_H);
                draw_text(canvas, PF22, vx, vy, val_buf, val_col, false, 5);
            }
        } else {
            const int16_t content_h = with_bar ? static_cast<int16_t>(ch - 8) : ch;
            const int16_t ly = static_cast<int16_t>(
                cy + (content_h - suzu::fonts::pf12::CHAR_H) / 2);
            const int16_t vy = static_cast<int16_t>(
                cy + (content_h - suzu::fonts::pf22::CHAR_H) / 2);
            const int16_t vx = static_cast<int16_t>(
                std::max<int16_t>(cx + 40, cx + cw - 8 - val_w));
            draw_text(canvas, PF12,
                      static_cast<int16_t>(cx + 8), ly,
                      item.label, lbl_col, true, 6);
            if (show_val) {
                draw_text(canvas, PF22, vx, vy, val_buf, val_col, false, 5);
            }

            if (with_bar && item.has_pct && ch >= 34) {
                const int16_t bx = static_cast<int16_t>(cx + 8);
                const int16_t by = static_cast<int16_t>(cy + ch - 7);
                const int16_t bw = static_cast<int16_t>(cw - 16);
                const int16_t fw = static_cast<int16_t>((bw * item.pct) / 100u);
                const uint16_t track_col = item.hot ? blend565(COL_HOT_BG, COL_HOT_FG, 55) : COL_TRACK;
                const uint16_t fill_col = item.hot ? COL_HOT_FG : accent_for_percent(item.pct);
                canvas.fillRect(bx, by, bw, 3, track_col);
                if (fw > 0) {
                    canvas.fillRect(bx, by, fw, 3, fill_col);
                }
            }
        }
    }
};

} // namespace suzu::tdisplay
