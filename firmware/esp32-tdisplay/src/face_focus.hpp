#pragma once

#include <Arduino.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "face.hpp"
#include "tdisplay_ui.hpp"

namespace suzu::tdisplay {

/// Focus face: highlights the busiest metric in a large hero panel with compact companion pills.
class FaceFocus : public Face {
public:
    const char* name() const override { return "focus"; }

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

        // Pick the highest-utilization metric as the hero (ties favor earlier order: CPU first).
        size_t hero_idx = 0;
        for (size_t i = 1; i < count; ++i) {
            if (items[i].has_pct && (!items[hero_idx].has_pct || items[i].pct > items[hero_idx].pct)) {
                hero_idx = i;
            }
        }
        const MetricItem& hero = items[hero_idx];

        canvas.fillRect(0, 24, w, static_cast<int16_t>(h - 24), COL_BG);

        const int16_t top = 29;
        const int16_t bottom = has_progress ? static_cast<int16_t>(h - 21) : static_cast<int16_t>(h - 6);
        const int16_t avail_h = static_cast<int16_t>(bottom - top);
        const int16_t margin_x = portrait ? 6 : 10;
        const int16_t avail_w = static_cast<int16_t>(w - 2 * margin_x);

        const size_t others = count - 1;
        const int16_t pill_h = (others == 0)
                                   ? 0
                                   : (portrait ? static_cast<int16_t>(others * 28 + 4) : 28);
        const int16_t hero_h = static_cast<int16_t>(avail_h - pill_h - (others > 0 ? 6 : 0));

        const bool blink_off = suzu::hot_blink_hidden(now_ms, core.quiet());

        // Hero card with color-coded left accent stripe & wide segmented utilization bar
        const uint16_t card_bg = hero.hot ? COL_HOT_BG : COL_CARD;
        const uint16_t card_border = hero.hot ? COL_HOT_FG : COL_BORDER;
        const uint16_t lbl_col = hero.hot ? COL_HOT_FG : COL_MUTED;
        const uint16_t accent = hero.hot ? COL_HOT_FG : (hero.has_pct ? accent_for_percent(hero.pct) : COL_TEAL);
        const uint16_t val_col = hero.hot ? COL_HOT_FG : (hero.has_pct ? metric_color(hero.pct) : COL_TEXT);
        const uint16_t track_col = hero.hot ? blend565(COL_HOT_BG, COL_HOT_FG, 55) : COL_TRACK;

        canvas.fillRoundRect(margin_x, top, avail_w, hero_h, 5, card_bg);
        canvas.drawRoundRect(margin_x, top, avail_w, hero_h, 5, card_border);
        canvas.fillRect(margin_x, static_cast<int16_t>(top + 4), 4, static_cast<int16_t>(hero_h - 8), accent);

        char hero_val[16];
        if (hero.has_pct) {
            std::snprintf(hero_val, sizeof(hero_val), "%u%%", static_cast<unsigned>(hero.pct));
        } else {
            std::snprintf(hero_val, sizeof(hero_val), "%s", hero.raw);
        }

        const bool show_hero_val = !(hero.hot && blink_off);
        if (portrait) {
            draw_text(canvas, PF15, static_cast<int16_t>(margin_x + 12), static_cast<int16_t>(top + 10),
                      hero.label, lbl_col, true, 8);
            if (show_hero_val) {
                const int16_t vw = static_cast<int16_t>(std::strlen(hero_val) * suzu::fonts::pf22::CHAR_W);
                draw_text(canvas, PF22,
                          static_cast<int16_t>(margin_x + (avail_w - vw) / 2),
                          static_cast<int16_t>(top + (hero_h - suzu::fonts::pf22::CHAR_H) / 2),
                          hero_val, val_col, false, 6);
            }
        } else {
            const int16_t row_y = static_cast<int16_t>(top + (hero_h - 14 - suzu::fonts::pf22::CHAR_H) / 2);
            draw_text(canvas, PF15, static_cast<int16_t>(margin_x + 14),
                      static_cast<int16_t>(row_y + 4), hero.label, lbl_col, true, 8);
            if (show_hero_val) {
                const int16_t vw = static_cast<int16_t>(std::strlen(hero_val) * suzu::fonts::pf22::CHAR_W);
                draw_text(canvas, PF22,
                          static_cast<int16_t>(margin_x + avail_w - 12 - vw),
                          row_y, hero_val, val_col, false, 6);
            }
        }

        // Segmented utilization bar along the bottom of the hero card
        if (hero.has_pct) {
            const int16_t bx = static_cast<int16_t>(margin_x + 12);
            const int16_t bw = static_cast<int16_t>(avail_w - 22);
            const int16_t by = static_cast<int16_t>(top + hero_h - 12);
            const int16_t segs = portrait ? 10 : 16;
            const int16_t seg_gap = 2;
            const int16_t seg_w = static_cast<int16_t>((bw - seg_gap * (segs - 1)) / segs);
            const int16_t lit = static_cast<int16_t>((static_cast<int32_t>(hero.pct) * segs + 50) / 100);
            for (int16_t s = 0; s < segs; ++s) {
                const int16_t sx = static_cast<int16_t>(bx + s * (seg_w + seg_gap));
                canvas.fillRect(sx, by, seg_w, 5, (s < lit) ? accent : track_col);
            }
        }

        // Companion pills for the remaining metrics
        if (others > 0) {
            const int16_t py = static_cast<int16_t>(top + hero_h + 6);
            if (portrait) {
                const int16_t row_h = 24;
                const int16_t row_gap = 4;
                size_t slot = 0;
                for (size_t i = 0; i < count; ++i) {
                    if (i == hero_idx) {
                        continue;
                    }
                    const int16_t ry = static_cast<int16_t>(py + static_cast<int16_t>(slot) * (row_h + row_gap));
                    draw_pill(canvas, margin_x, ry, avail_w, row_h, items[i], blink_off);
                    ++slot;
                }
            } else {
                const int16_t gap_x = 6;
                const int16_t pw = static_cast<int16_t>(
                    (avail_w - gap_x * static_cast<int16_t>(others - 1)) / static_cast<int16_t>(others));
                size_t slot = 0;
                for (size_t i = 0; i < count; ++i) {
                    if (i == hero_idx) {
                        continue;
                    }
                    const int16_t px = static_cast<int16_t>(
                        margin_x + static_cast<int16_t>(slot) * (pw + gap_x));
                    draw_pill(canvas, px, py, pw, pill_h, items[i], blink_off);
                    ++slot;
                }
            }
        }

        if (has_progress) {
            render_progress_strip(canvas, progress_entry);
        }
    }

    static void draw_pill(GFXcanvas16& canvas,
                          int16_t px,
                          int16_t py,
                          int16_t pw,
                          int16_t ph,
                          const ui::MetricItem& item,
                          bool blink_off) {
        using namespace ui;
        const uint16_t pill_bg = item.hot ? COL_HOT_BG : COL_CARD;
        const uint16_t pill_border = item.hot ? COL_HOT_FG : COL_BORDER;
        const uint16_t lbl_col = item.hot ? COL_HOT_FG : COL_MUTED;
        canvas.fillRoundRect(px, py, pw, ph, 4, pill_bg);
        canvas.drawRoundRect(px, py, pw, ph, 4, pill_border);

        const int16_t ty = static_cast<int16_t>(py + (ph - suzu::fonts::pf12::CHAR_H) / 2);
        draw_text(canvas, PF12, static_cast<int16_t>(px + 6), ty, item.label, lbl_col, true, 4);

        if (item.hot && blink_off) {
            return;
        }
        char vbuf[12];
        uint16_t vcol = item.hot ? COL_HOT_FG : COL_TEXT;
        if (item.has_pct) {
            std::snprintf(vbuf, sizeof(vbuf), "%u%%", static_cast<unsigned>(item.pct));
            if (!item.hot) {
                vcol = metric_color(item.pct);
            }
        } else {
            std::snprintf(vbuf, sizeof(vbuf), "%s", item.raw);
        }
        const int16_t vw = static_cast<int16_t>(std::strlen(vbuf) * suzu::fonts::pf12::CHAR_W);
        draw_text(canvas, PF12,
                  static_cast<int16_t>(std::max<int16_t>(px + 32, px + pw - 6 - vw)),
                  ty, vbuf, vcol, false, 5);
    }
};

} // namespace suzu::tdisplay
